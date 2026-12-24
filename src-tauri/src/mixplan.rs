//! When to mix: where the blend out of a track starts, how long it runs and
//! where the next track comes in, from both tracks' phrases and parts; and
//! the tempo and key advice for the pair. One planner for Automix, the
//! transition editor and the hints on the decks and in the picks.

use std::path::Path;

use dj_engine::analysis::structure::Structure;
use dj_engine::Beatgrid;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::automix::{self, DeckView, Mode, Settings};
use crate::suggest::{self, KeyMatch};
use crate::AppState;

/// Blend lengths that fit the tracks, longest first (beats of the outgoing
/// track).
const FIT: [f64; 4] = [64.0, 32.0, 16.0, 8.0];
/// An outro or intro shorter than this (beats) says nothing about the
/// length.
const MIN_PART: f64 = 16.0;
/// Beats a late re-plan leaves at least.
const LATE_ROOM: f64 = 8.0;
const EPS: f64 = 0.01;
/// A cue this close (seconds) to the first audible beat was not moved by
/// the DJ.
const CUE_KEPT: f64 = 0.05;
/// Files planned at most per `mix_plans`.
const MAX_PLANS: usize = 30;

/// Why a point is where it is (the window words it).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    Hand,
    Outro,
    Phrase,
    Bar,
    Late,
    Drop,
    Intro,
    FirstBar,
    Cue,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    /// Seconds of A where the blend starts, and its length in seconds of A.
    pub start: f64,
    pub len: f64,
    pub mode: Mode,
    /// The length in beats of A, when it counts beats.
    pub beats: Option<f64>,
    /// Seconds of B to start B from.
    pub entry: Option<f64>,
    /// Seconds after the start when B's main part arrives.
    pub drop_in: Option<f64>,
    pub why_out: Why,
    pub why_in: Option<Why>,
}

/// The mix from A into B. Phrases count only for a beatmatched mix with
/// both tempos known and A's structure known; otherwise it is Automix's
/// plain plan. `from`: A's position now, to plan again past a start that
/// has gone by (advice only; Automix mixes from where it is).
pub fn plan_mix(s: &Settings, a: &DeckView, b: &DeckView, from: Option<f64>) -> Plan {
    let (start, len, mode) = automix::plan(s, a, b);
    let legacy = Plan {
        start,
        len,
        mode,
        beats: (mode == Mode::Smart).then_some(s.beats as f64),
        entry: None,
        drop_in: None,
        why_out: if a.mix_out.is_some() { Why::Hand } else { Why::Bar },
        why_in: None,
    };
    let ga = a.grid.or_else(|| a.bpm.map(|bpm| Beatgrid::new(bpm, a.first_beat)));
    let (Some(sa), Some(ga), Some(a_bpm), Some(b_bpm)) = (a.structure.as_deref(), ga, a.bpm, b.bpm) else { return legacy };
    if !s.phrases || mode != Mode::Smart {
        return legacy;
    }
    let m = ratio(a_bpm, b_bpm);
    let sb = b.structure.as_deref();
    let end = automix::track_end(a);
    // Bars run to the last bar line, which may come up to ¾ of a beat after
    // the sound stops (a last kick dying away): count to it, as the outro's
    // bars are counted, but never past the file.
    let end_beat = ga.beat_at(end).max(sa.last_bar.min(ga.beat_at(a.duration)));

    // How long: as long as A's outro and B's intro allow.
    let outro_a = sa.outro_at.map(|o| end_beat - o).filter(|&n| n >= MIN_PART);
    let intro_b = sb.and_then(intro).filter(|&n| n >= MIN_PART).map(|n| n / m);
    let known = [outro_a, intro_b].into_iter().flatten().reduce(f64::min);
    let mut beats = match known {
        Some(k) if s.fit => FIT.into_iter().find(|&n| n <= k + EPS).unwrap_or(8.0),
        _ => s.beats as f64,
    };

    // Where: the hand point, else a phrase line of the outro.
    let (mut start, mut why_out) = match a.mix_out {
        Some(t) => (t, Why::Hand),
        None => {
            let (at, why) = out_point(sa, end_beat, beats);
            (ga.time_of(at), why)
        }
    };
    start = start.clamp(0.0, a.duration.max(0.0));
    let mut counted = true;

    // Past the start already: the next line that leaves room.
    if let Some(pos) = from.filter(|&p| start < p + 2.0) {
        why_out = Why::Late;
        let lim = (ga.beat_at(pos + 2.0) / 4.0).ceil() * 4.0;
        let room = |c: &f64| end_beat - c >= LATE_ROOM - EPS;
        let four = sa.first_bar + 16.0 * ((lim - sa.first_bar) / 16.0).ceil().max(0.0);
        let c = sa.phrases.iter().copied().filter(|c| *c >= lim - EPS).find(room).or(Some(four).filter(room)).unwrap_or(lim);
        match [64.0, 32.0, 16.0, 8.0, 4.0].into_iter().find(|&n| n <= beats.min(end_beat - c) + EPS) {
            Some(n) => {
                beats = n;
                start = ga.time_of(c).clamp(0.0, a.duration.max(0.0));
            }
            None => {
                // Not a bar left: blend over what is left.
                beats = (end_beat - ga.beat_at(pos)).max(0.0);
                start = pos;
                counted = false;
            }
        }
    }
    let len = if counted { ga.span(start, beats) } else { end - start };
    let len = len.min(a.duration - start).max(0.0);

    // B's entry: its drop lands as the blend ends.
    let gb = b.grid.unwrap_or_else(|| Beatgrid::new(b_bpm, b.first_beat));
    let (entry_beat, why_in) = entry(b, sb, beats * m);
    let entry = entry_beat.map(|e| gb.time_of(e).max(0.0));
    let drop_in = entry_beat
        .zip(sb.and_then(|sb| sb.main_at))
        .map(|(e, main)| ga.span(start, (main - e) / m))
        .filter(|&d| d > 0.0);
    Plan { start, len, mode, beats: counted.then_some(beats), entry, drop_in, why_out, why_in }
}

/// B beats per A beat once B follows A's tempo: 1, 2 or ½, whichever
/// needs the smallest change (as the engine's sync picks it).
pub(crate) fn ratio(a_bpm: f64, b_bpm: f64) -> f64 {
    let off = |m: f64| (a_bpm * m / b_bpm).ln().abs();
    [1.0, 2.0, 0.5].into_iter().min_by(|x, y| off(*x).total_cmp(&off(*y))).unwrap_or(1.0)
}

/// Beats before the main part.
fn intro(s: &Structure) -> Option<f64> {
    Some(s.main_at? - s.first_bar)
}

/// The beat of A to start the blend on, `beats` long: the last phrase line
/// in the outro that leaves room, else a 4-bar line there, else any phrase
/// line, else the bar line before the beats run out.
fn out_point(sa: &Structure, end_beat: f64, beats: f64) -> (f64, Why) {
    let fits = |c: f64| c + beats <= end_beat + EPS;
    let in_outro = |c: f64| sa.outro_at.is_none_or(|o| c >= o - EPS);
    fn last(it: impl Iterator<Item = f64>) -> Option<f64> {
        it.reduce(f64::max)
    }
    let lines = || sa.phrases.iter().copied();
    if let Some(c) = last(lines().chain(sa.outro_at).filter(|&c| fits(c) && in_outro(c))) {
        let outro = sa.outro_at.is_some_and(|o| (c - o).abs() < EPS);
        return (c, if outro { Why::Outro } else { Why::Phrase });
    }
    let k = ((end_beat + EPS - beats - sa.first_bar) / 16.0).floor();
    let four = sa.first_bar + 16.0 * k;
    if k >= 0.0 && in_outro(four) {
        return (four, Why::Phrase);
    }
    if let Some(c) = last(lines().filter(|&c| fits(c))) {
        return (c, Why::Phrase);
    }
    (((end_beat - beats) / 4.0).floor() * 4.0, Why::Bar)
}

/// The beat of B to start it from, for a blend `beats_b` beats of B long,
/// and why. None when the DJ chose (a hand Mix in, a moved cue) or B's
/// parts are not known.
fn entry(b: &DeckView, sb: Option<&Structure>, beats_b: f64) -> (Option<f64>, Option<Why>) {
    if b.mix_in.is_some() {
        return (None, Some(Why::Hand));
    }
    let Some(sb) = sb else { return (None, None) };
    if b.cue.is_some_and(|c| (c - sb.auto_cue).abs() > CUE_KEPT) {
        return (None, Some(Why::Cue));
    }
    match (sb.main_at, intro(sb)) {
        (Some(main), Some(n)) if n >= MIN_PART => {
            let want = main - beats_b;
            let want = sb.first_bar + 4.0 * ((want - sb.first_bar) / 4.0).round();
            if want >= sb.first_bar {
                (Some(want), Some(Why::Drop))
            } else {
                // The intro is shorter than the blend.
                (Some(sb.first_bar), Some(Why::Intro))
            }
        }
        _ => (Some(sb.first_bar), Some(Why::FirstBar)),
    }
}

/// Tempo and key advice for bringing B in under A as it is heard now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Advice {
    /// B's tempo change to match, percent (0.1 steps), and whether at half
    /// or double time.
    pub shift: Option<f64>,
    pub half: bool,
    pub key: Option<KeyMatch>,
    /// Both keys known and they do not mix.
    pub clash: bool,
    /// Key Match on B that makes them mix, semitones.
    pub key_fix: Option<i32>,
    /// The tempo change moves B's pitch audibly: Key Lock helps.
    pub key_lock: bool,
}

pub fn advise(heard_bpm: Option<f64>, heard_camelot: Option<&str>, b_bpm: Option<f64>, b_camelot: Option<&str>) -> Advice {
    let tempo = heard_bpm.zip(b_bpm).and_then(|(h, b)| suggest::tempo_shift(h, b));
    // + 0.0 turns -0.0 into 0.0.
    let shift = tempo.map(|(s, _)| (s * 10.0).round() / 10.0 + 0.0);
    let key = suggest::key_match(heard_camelot, b_camelot);
    let valid = |c: Option<&str>| c.and_then(|c| suggest::shift_camelot(c, 0)).is_some();
    let clash = key.is_none() && valid(heard_camelot) && valid(b_camelot);
    Advice {
        shift,
        half: tempo.is_some_and(|(_, h)| h),
        key,
        clash,
        key_fix: if clash { suggest::key_fix(heard_camelot, b_camelot) } else { None },
        key_lock: b_camelot.is_some() && shift.is_some_and(|s| (12.0 * (1.0 + s / 100.0).log2()).abs() >= 0.3),
    }
}

/// A plan as the window shows it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MixAdvice {
    pub from: String,
    pub to: Option<String>,
    pub out_at: f64,
    pub len: f64,
    pub mode: Mode,
    pub bars: Option<f64>,
    /// The planned entry, else B's Mix in, else B's cue.
    pub in_at: Option<f64>,
    pub drop_in: Option<f64>,
    pub why_out: Why,
    pub why_in: Option<Why>,
    pub outro_bars: Option<u32>,
    pub intro_bars: Option<u32>,
    #[serde(flatten)]
    pub advice: Advice,
}

/// What is heard on A now: tempo with the fader, key after pitch.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Heard {
    pub bpm: Option<f64>,
    pub camelot: Option<String>,
}

pub fn advice_for(a: &DeckView, b: &DeckView, plan: &Plan, heard: &Heard, b_camelot: Option<&str>) -> MixAdvice {
    MixAdvice {
        from: a.path.clone().unwrap_or_default(),
        to: b.path.clone(),
        out_at: plan.start,
        len: plan.len,
        mode: plan.mode,
        bars: plan.beats.map(|n| n / 4.0),
        in_at: plan.entry.or(b.mix_in).or(b.cue),
        drop_in: plan.drop_in,
        why_out: plan.why_out,
        why_in: plan.why_in,
        outro_bars: a.structure.as_ref().and_then(|s| s.outro_bars()).map(|n| n as u32),
        intro_bars: b.structure.as_ref().and_then(|s| s.intro_bars()).map(|n| n as u32),
        advice: advise(heard.bpm, heard.camelot.as_deref(), b.bpm, b_camelot),
    }
}

/// Settings to plan with: Automix's own while it plays; otherwise always a
/// beatmatched mix, as a DJ mixing by hand does it. And the deck Automix
/// plays from, while it is on.
fn settings(st: &AppState) -> (Settings, Option<usize>) {
    let (on, s, deck) = {
        let rt = st.automix.lock().unwrap();
        (rt.automix.on, rt.automix.settings, rt.automix.current())
    };
    if on { (s, deck) } else { (Settings { mode: Mode::Smart, ..s }, None) }
}

/// Where A is now, to plan again past a start gone by; none on Automix's
/// deck, which mixes by its own plan (so the hints show that one).
fn late_from(auto: Option<usize>, from: usize, a: &DeckView) -> Option<f64> {
    (auto != Some(from)).then_some(a.position)
}

/// The key of the track on a deck: the library's, else its analysis'.
fn deck_camelot(st: &AppState, deck: usize, path: &str) -> Option<String> {
    if let Some(c) = st.db.track(path).and_then(|t| t.camelot) {
        return Some(c);
    }
    let a = st.decks.lock().unwrap().get(deck).and_then(|s| s.analysis.clone())?;
    crate::library::track_key(&st.paths.data, Path::new(path), &a).1
}

/// The mix from deck `from` into deck `to` (or into any track at A's tempo).
/// None when A holds no analysed track.
#[tauri::command]
pub async fn mix_pair(app: AppHandle, from: usize, to: Option<usize>, heard: Heard) -> Result<Option<MixAdvice>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let (s, auto) = settings(&st);
        let snap = st.engine.snapshot();
        let a = automix::deck_view(&st, &snap, from)?;
        let to = to.filter(|&t| t != from);
        let on_deck = to.and_then(|t| automix::deck_view(&st, &snap, t).map(|v| (t, v)));
        let camelot = on_deck.as_ref().and_then(|(t, v)| deck_camelot(&st, *t, v.path.as_deref()?));
        // No B: a stand-in at A's tempo keeps the mix beatmatched.
        let b = on_deck.map(|(_, v)| v).unwrap_or(DeckView { bpm: a.bpm, ..DeckView::default() });
        let plan = plan_mix(&s, &a, &b, late_from(auto, from, &a));
        let mut m = advice_for(&a, &b, &plan, &heard, camelot.as_deref());
        if b.path.is_none() {
            // The stand-in's tempo is A's own: nothing to advise on.
            m.advice = Advice::default();
        }
        Some(m)
    })
    .await
    .map_err(|e| e.to_string())
}

/// The mix from deck `from` into each file (at most 30, in order); None for
/// files not analysed yet, or all None when A holds no analysed track.
#[tauri::command]
pub async fn mix_plans(app: AppHandle, from: usize, to: Vec<String>, heard: Heard) -> Result<Vec<Option<MixAdvice>>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let st = app.state::<AppState>();
        let to = &to[..to.len().min(MAX_PLANS)];
        let (s, auto) = settings(&st);
        let snap = st.engine.snapshot();
        let Some(a) = automix::deck_view(&st, &snap, from) else { return vec![None; to.len()] };
        let now = late_from(auto, from, &a);
        to.iter()
            .map(|path| {
                let (b, file) = automix::view_of(&st, path);
                file?;
                let camelot = st.db.track(path).and_then(|t| t.camelot);
                let plan = plan_mix(&s, &a, &b, now);
                Some(advice_for(&a, &b, &plan, &heard, camelot.as_deref()))
            })
            .collect()
    })
    .await
    .map_err(|e| e.to_string())
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Arc;

    use dj_engine::analysis::structure::{Part, Section};
    use dj_engine::Pin;

    use super::*;

    /// A track on `Beatgrid::new(120, 0)` (a bar is 2 s): `bars` long, its
    /// main part from bar `main`, its outro from bar `outro`, phrases every
    /// 8 bars.
    pub(crate) fn song(path: &str, bars: f64, main: f64, outro: Option<f64>) -> DeckView {
        let last = bars * 4.0;
        let mut sections = Vec::new();
        if main > 0.0 {
            sections.push(Section { from: 0.0, to: main * 4.0, part: Part::Intro });
        }
        sections.push(Section { from: main * 4.0, to: outro.map_or(last, |o| o * 4.0), part: Part::Main });
        if let Some(o) = outro {
            sections.push(Section { from: o * 4.0, to: last, part: Part::Outro });
        }
        let s = Structure {
            shift: 0,
            bar_sure: 1.0,
            phrase_sure: 1.0,
            first_bar: 0.0,
            last_bar: last,
            phrases: (0..).map(|k| k as f64 * 32.0).take_while(|&b| b < last).collect(),
            sections,
            main_at: Some(main * 4.0),
            outro_at: outro.map(|o| o * 4.0),
            auto_cue: 0.0,
            sound_end: bars * 2.0,
        };
        DeckView {
            path: Some(path.into()),
            ready: true,
            duration: bars * 2.0 + 4.0,
            bpm: Some(120.0),
            grid: Some(Beatgrid::new(120.0, 0.0)),
            sound_end: Some(bars * 2.0),
            cue: Some(0.0),
            structure: Some(Arc::new(s)),
            ..DeckView::default()
        }
    }

    fn close(x: f64, y: f64) -> bool {
        (x - y).abs() < 1e-9
    }

    #[test]
    fn an_outro_mix_lands_the_drop_on_time() {
        let a = song("a", 96.0, 16.0, Some(80.0));
        let b = song("b", 96.0, 16.0, Some(80.0));
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert_eq!(p.beats, Some(64.0), "outro and intro both 16 bars");
        assert!(close(p.start, 160.0) && close(p.len, 32.0), "{p:?}");
        assert_eq!((p.why_out, p.why_in), (Why::Outro, Some(Why::Drop)));
        assert_eq!(p.entry, Some(0.0), "B from its first bar");
        assert!(close(p.drop_in.unwrap(), p.len), "B's drop as the blend ends");
    }

    #[test]
    fn a_short_intro_shortens_the_mix() {
        let a = song("a", 96.0, 16.0, Some(80.0));
        let b = song("b", 96.0, 8.0, Some(80.0));
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert_eq!(p.beats, Some(32.0));
        assert!(close(p.start, 176.0) && close(p.len, 16.0), "the last phrase that fits: bar 88");
        assert_eq!((p.why_out, p.why_in, p.entry), (Why::Phrase, Some(Why::Drop), Some(0.0)));
        assert!(close(p.drop_in.unwrap(), 16.0));

        // B at double the tempo: its 8 bars of intro last 16 of A's beats.
        let double = DeckView { bpm: Some(240.0), grid: Some(Beatgrid::new(240.0, 0.0)), ..b.clone() };
        let p = plan_mix(&Settings::default(), &a, &double, None);
        assert_eq!((p.beats, p.entry, p.why_in), (Some(16.0), Some(0.0), Some(Why::Drop)));
        // An intro longer than the blend: B starts into it.
        let long = song("b", 96.0, 24.0, Some(80.0));
        let p = plan_mix(&Settings::default(), &a, &long, None);
        assert_eq!((p.beats, p.entry, p.why_in), (Some(64.0), Some(16.0), Some(Why::Drop)));
        // Fit off, 64 beats asked: the intro is shorter than that.
        let s = Settings { fit: false, beats: 64, ..Settings::default() };
        let p = plan_mix(&s, &a, &b, None);
        assert_eq!((p.beats, p.entry, p.why_in), (Some(64.0), Some(0.0), Some(Why::Intro)));
    }

    #[test]
    fn a_moved_cue_is_left_alone() {
        let a = song("a", 96.0, 16.0, Some(80.0));
        let b = DeckView { cue: Some(5.0), ..song("b", 96.0, 16.0, Some(80.0)) };
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert_eq!((p.entry, p.why_in, p.drop_in), (None, Some(Why::Cue), None));
        let m = advice_for(&a, &b, &p, &Heard::default(), None);
        assert_eq!(m.in_at, Some(5.0), "B starts at its cue");
        // Within 50 ms it is still the first audible beat.
        let b = DeckView { cue: Some(0.04), ..b };
        assert_eq!(plan_mix(&Settings::default(), &a, &b, None).why_in, Some(Why::Drop));
    }

    #[test]
    fn a_hand_mix_in_wins() {
        let a = DeckView { mix_out: Some(100.0), ..song("a", 96.0, 16.0, Some(80.0)) };
        let b = DeckView { mix_in: Some(12.0), ..song("b", 96.0, 16.0, Some(80.0)) };
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert_eq!((p.start, p.why_out), (100.0, Why::Hand));
        assert!(close(p.len, 32.0), "the fitted length from there");
        assert_eq!((p.entry, p.why_in), (None, Some(Why::Hand)));
        assert_eq!(advice_for(&a, &b, &p, &Heard::default(), None).in_at, Some(12.0));
    }

    #[test]
    fn without_phrases_the_old_plan_holds() {
        let a = song("a", 96.0, 16.0, Some(80.0));
        let b = song("b", 96.0, 16.0, Some(80.0));
        let same = |s: &Settings, a: &DeckView, b: &DeckView| {
            let p = plan_mix(s, a, b, None);
            assert_eq!((p.start, p.len, p.mode), automix::plan(s, a, b));
            assert_eq!((p.entry, p.drop_in, p.why_in, p.why_out), (None, None, None, Why::Bar));
            p
        };
        let p = same(&Settings { phrases: false, ..Settings::default() }, &a, &b);
        assert_eq!(p.beats, Some(16.0));
        let p = same(&Settings { mode: Mode::Fade, ..Settings::default() }, &a, &b);
        assert_eq!((p.mode, p.beats), (Mode::Fade, None));
        same(&Settings::default(), &DeckView { structure: None, ..a.clone() }, &b);
        // No tempo on B: a fade, whatever the phrases.
        same(&Settings::default(), &a, &DeckView { bpm: None, grid: None, ..b });
    }

    #[test]
    fn a_fit_with_one_side_known() {
        let a = song("a", 96.0, 16.0, Some(80.0));
        let b = DeckView { structure: None, ..song("b", 96.0, 16.0, None) };
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert_eq!((p.beats, p.why_out), (Some(64.0), Why::Outro), "A's outro alone");
        assert_eq!((p.entry, p.why_in), (None, None), "B's parts unknown");
        let short = song("a", 96.0, 16.0, Some(88.0));
        assert_eq!(plan_mix(&Settings::default(), &short, &b, None).beats, Some(32.0));
        // Neither known: the length asked for.
        let plain = song("a", 96.0, 16.0, None);
        let p = plan_mix(&Settings::default(), &plain, &b, None);
        assert_eq!(p.beats, Some(16.0));
        assert!(close(p.start, 176.0), "the last phrase line that fits");
        // B's intro alone, and fit off.
        let p = plan_mix(&Settings::default(), &plain, &song("b", 96.0, 8.0, None), None);
        assert_eq!(p.beats, Some(32.0));
        let s = Settings { fit: false, ..Settings::default() };
        assert_eq!(plan_mix(&s, &a, &song("b", 96.0, 8.0, None), None).beats, Some(16.0));
    }

    #[test]
    fn the_bar_fallback_counts_from_the_downbeat() {
        // Bar 1 on beat 4 of a grid whose beat 0 is at 0.3 s; no phrases
        // known: 4-bar lines from bar 1.
        let mut a = song("a", 96.0, 0.0, None);
        let s = Arc::make_mut(a.structure.as_mut().unwrap());
        s.first_bar = 4.0;
        s.last_bar = 380.0;
        s.phrases.clear();
        s.main_at = None;
        a.grid = Some(Beatgrid::new(120.0, 0.3));
        a.sound_end = Some(190.3);
        let b = DeckView { structure: None, ..song("b", 96.0, 16.0, None) };
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert_eq!(p.why_out, Why::Phrase);
        assert!(close(p.start, 0.3 + 356.0 * 0.5), "beat 356 = 4 + 16·22: {}", p.start);
        // Not even a 4-bar line fits: the bar line before the beats run out.
        let tiny = Structure { first_bar: 16.0, ..a.structure.as_deref().unwrap().clone() };
        assert_eq!(out_point(&tiny, 30.0, 16.0), (12.0, Why::Bar));
    }

    #[test]
    fn a_late_plan_takes_the_next_line() {
        let a = song("a", 96.0, 16.0, Some(80.0));
        let b = song("b", 96.0, 16.0, Some(80.0));
        let s = Settings::default();
        // At 165 s, past the planned 160 s: the phrase line at bar 88.
        let p = plan_mix(&s, &a, &b, Some(165.0));
        assert_eq!((p.why_out, p.beats), (Why::Late, Some(32.0)));
        assert!(close(p.start, 176.0) && close(p.len, 16.0), "{p:?}");
        assert_eq!((p.entry, p.why_in), (Some(16.0), Some(Why::Drop)), "B later in, so its drop still lands");
        assert!(close(p.drop_in.unwrap(), 16.0));
        // At 185 s: the bar line at beat 376 leaves 8 beats.
        let p = plan_mix(&s, &a, &b, Some(185.0));
        assert_eq!(p.beats, Some(8.0));
        assert!(close(p.start, 188.0) && close(p.len, 4.0), "{p:?}");
        // At 190.5 s no bar is left: over what remains.
        let p = plan_mix(&s, &a, &b, Some(190.5));
        assert_eq!((p.why_out, p.beats), (Why::Late, None));
        assert!(close(p.start, 190.5) && close(p.len, 1.5), "{p:?}");
        // Before the start, nothing changes.
        assert_eq!(plan_mix(&s, &a, &b, Some(100.0)), plan_mix(&s, &a, &b, None));
        // On Automix's deck the hints keep Automix's own plan.
        let late = DeckView { position: 158.5, ..a };
        assert_eq!((late_from(Some(0), 0, &late), late_from(Some(1), 0, &late), late_from(None, 0, &late)), (None, Some(158.5), Some(158.5)));
    }

    #[test]
    fn the_outro_counts_to_its_last_bar_line() {
        // The sound stops 0.3 s before the last bar line (a last kick dying
        // away): its outro is still as many bars as the window shows.
        let short = |outro: f64| {
            let mut a = DeckView { sound_end: Some(191.7), ..song("a", 96.0, 16.0, Some(outro)) };
            Arc::make_mut(a.structure.as_mut().unwrap()).sound_end = 191.7;
            a
        };
        let b = song("b", 96.0, 16.0, Some(80.0));
        let p = plan_mix(&Settings::default(), &short(80.0), &b, None);
        assert_eq!((p.beats, p.why_out), (Some(64.0), Why::Outro), "16 bars of outro and of intro");
        assert!(close(p.start, 160.0) && close(p.len, 32.0), "{p:?}");
        // Fit off, 32 beats into an 8-bar outro: from the outro, not from a
        // phrase line in the main part.
        let s = Settings { fit: false, beats: 32, ..Settings::default() };
        let p = plan_mix(&s, &short(88.0), &b, None);
        assert_eq!((p.beats, p.why_out), (Some(32.0), Why::Outro));
        assert!(close(p.start, 176.0) && close(p.len, 16.0), "{p:?}");
    }

    #[test]
    fn a_floating_grid_plans_by_time() {
        // 64 slow beats over the first 36 s, then 120 BPM.
        let grid = Beatgrid::floating(120.0, &[Pin { beat: 0.0, time: 0.0 }, Pin { beat: 64.0, time: 36.0 }]).unwrap();
        let mut a = song("a", 96.0, 16.0, Some(80.0));
        a.grid = Some(grid);
        a.sound_end = Some(grid.time_of(384.0));
        a.duration = a.sound_end.unwrap() + 4.0;
        let local = grid.local(10.0);
        (a.bpm, a.first_beat) = (Some(local.bpm), local.first_beat);
        let b = song("b", 96.0, 16.0, Some(80.0));
        let p = plan_mix(&Settings::default(), &a, &b, None);
        assert!(close(p.start, 164.0) && close(p.len, 32.0), "outro at beat 320 = 164 s: {p:?}");
        assert!(close(p.drop_in.unwrap(), 32.0));
        // A hand point in the slow part: 64 beats along the grid from there.
        let p = plan_mix(&Settings::default(), &DeckView { mix_out: Some(9.0), ..a }, &b, None);
        assert!(close(p.len, grid.time_of(80.0) - 9.0), "{}", p.len);
    }

    #[test]
    fn advice_for_tempo_and_key() {
        let x = advise(Some(124.0), Some("8A"), Some(126.0), Some("3B"));
        assert_eq!((x.shift, x.half, x.key, x.clash, x.key_fix, x.key_lock), (Some(-1.6), false, None, true, Some(-1), false));
        let x = advise(Some(123.6), Some("8A"), Some(120.0), Some("9A"));
        assert_eq!((x.shift, x.key, x.clash, x.key_fix, x.key_lock), (Some(3.0), Some(KeyMatch::Adjacent), false, None, true));
        let x = advise(Some(128.0), None, Some(64.0), Some("9A"));
        assert_eq!((x.shift, x.half, x.clash, x.key_lock), (Some(0.0), true, false, false));
        assert_eq!(advise(None, None, None, None), Advice::default());

        // As the window reads it.
        let a = song("/m/a.mp3", 96.0, 16.0, Some(80.0));
        let b = song("/m/b.mp3", 96.0, 16.0, Some(80.0));
        let p = plan_mix(&Settings::default(), &a, &b, None);
        // Same tempo as B (its grid is 120 BPM): no Key Lock hint, only the key clash.
        let heard = Heard { bpm: Some(120.0), camelot: Some("8A".into()) };
        let v = serde_json::to_value(advice_for(&a, &b, &p, &heard, Some("3B"))).unwrap();
        assert_eq!((v["from"].as_str(), v["to"].as_str()), (Some("/m/a.mp3"), Some("/m/b.mp3")));
        assert_eq!((v["outAt"].as_f64(), v["bars"].as_f64(), v["inAt"].as_f64()), (Some(160.0), Some(16.0), Some(0.0)));
        assert_eq!((v["mode"].as_str(), v["whyOut"].as_str(), v["whyIn"].as_str()), (Some("smart"), Some("outro"), Some("drop")));
        assert_eq!((v["outroBars"].as_u64(), v["introBars"].as_u64()), (Some(16), Some(16)));
        assert_eq!((v["keyFix"].as_i64(), v["clash"].as_bool(), v["keyLock"].as_bool()), (Some(-1), Some(true), Some(false)));
        assert!(v["key"].is_null() && v["dropIn"].is_number() && v["half"] == false);
        assert_eq!(serde_json::to_value(Why::FirstBar).unwrap(), "firstBar");
    }
}
