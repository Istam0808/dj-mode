//! Track structure: which beat opens a bar (the downbeat), where 8-bar
//! phrases start, and the parts of a club track (intro, main, break, drop,
//! outro).
//!
//! A pure function of the beat grid and the waveform, both cached, so the
//! whole library gets it without re-analysis, and it comes out the same at
//! any sample rate however the audio was read. The evidence is each beat's
//! level in the waveform's bands:
//! - Parts change on a bar line, mostly on a phrase line, so the change of
//!   level across a beat (novelty) peaks there.
//! - A crash on the one is highs louder than on the beats either side.
//!
//! All bar maths goes through `beat_at` / `time_of`, so floating grids work.

use super::waveform::Waveform;
use crate::track::Beatgrid;

/// Fewer bars of music than this: too short to tell parts apart.
const MIN_BARS: usize = 16;
/// The detected downbeat overrides "the first audible beat opens a bar"
/// only on this much music...
const OVERRIDE_BARS: usize = 32;
/// ...and only this sure.
const BAR_SURE: f32 = 0.35;
/// Phrases start off the first bar only this sure.
const PHRASE_SURE: f32 = 0.25;
/// Highs this much (of full scale) above the beats either side are an
/// accent; less is the wobble of hats, which would otherwise decide the
/// downbeat of a track with no accents at all.
const ACCENT: f64 = 0.02;
/// How much each band's change counts: low, mid, high, peak.
const W: [f64; 4] = [0.35, 0.20, 0.20, 0.25];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part { Intro, Main, Break, Drop, Outro }

/// A part, in beats of the grid [`analyse`] returns.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section { pub from: f64, pub to: f64, pub part: Part }

/// What [`analyse`] finds. Beats are on the grid it returns, where bar lines
/// are multiples of 4.
#[derive(Clone, Debug, PartialEq)]
pub struct Structure {
    /// The beat of the given grid that opens a bar (0-3), and how sure the
    /// bars and the phrases are (0-1).
    pub shift: u8, pub bar_sure: f32, pub phrase_sure: f32,
    /// The bar lines where the music starts and ends, beats.
    pub first_bar: f64, pub last_bar: f64,
    /// Beats where phrases start.
    pub phrases: Vec<f64>,
    /// The parts in order, from `first_bar` to `last_bar`.
    pub sections: Vec<Section>,
    /// Where the main part starts (`first_bar` when there is no intro) and
    /// the outro, beats. `None` when no part is full.
    pub main_at: Option<f64>, pub outro_at: Option<f64>,
    /// The first audible beat (the deck's default cue) and the end of the
    /// sound, seconds.
    pub auto_cue: f64, pub sound_end: f64,
}

impl Structure {
    /// Bars before the main part, if there is an intro.
    pub fn intro_bars(&self) -> Option<f64> {
        self.main_at.map(|m| (m - self.first_bar) / 4.0).filter(|&n| n > 0.0)
    }

    /// Bars of outro, if there is one.
    pub fn outro_bars(&self) -> Option<f64> {
        self.outro_at.map(|o| (self.last_bar - o) / 4.0).filter(|&n| n > 0.0)
    }
}

/// The grid renumbered so that beat 0 opens a bar, and the structure on it.
/// `bars_known`: the grid's bars are right already (set by hand or by us),
/// so it is kept as it is. `None` if the music is too short or silent, or
/// the tempo is implausible.
pub fn analyse(grid: &Beatgrid, wf: &Waveform, first_sound: f64, bars_known: bool) -> Option<(Beatgrid, Structure)> {
    // 1. The beats of music: from the first audible one to the last.
    let end = wf.sound_end()?;
    if !(40.0..=250.0).contains(&grid.bpm) {
        return None;
    }
    let b0 = grid.beat_at(first_sound).round() as i64;
    // A beat counts once a quarter of it sounds (a kick does), so a track
    // that stops on its last beat keeps its last bar.
    let b1 = (grid.beat_at(end) - 0.25).ceil() as i64 - 1;
    let beats = b1 - b0 + 1;
    if beats < 4 * MIN_BARS as i64 {
        return None;
    }

    // 2. Each beat's level; beat b is f[b - lo], with 8 beats either side
    // for the windows.
    let lo = b0 - 8;
    let f: Vec<[f64; 4]> = (lo..=b1 + 8).map(|b| level(wf, grid.time_of(b as f64), grid.time_of(b as f64 + 1.0))).collect();

    // 3-4. The downbeat. Without clear evidence, the first audible beat
    // opens bar 1: right whenever the music starts on the one, and never
    // worse than the detected grid's own beat 0, which is any beat at all.
    let prior = b0.rem_euclid(4) as usize;
    let (shift, bar_sure) = if bars_known {
        (0, 1.0)
    } else {
        let nov = novelty(&f, 4);
        let (mut d, mut acc) = ([0.0; 4], [0.0; 4]);
        for b in b0..=b1 {
            let i = (b - lo) as usize;
            let accent = (f[i][2] - (f[i - 1][2] + f[i + 1][2]) / 2.0 - ACCENT).max(0.0);
            let p = b.rem_euclid(4) as usize;
            d[p] += nov[i] * nov[i];
            acc[p] += accent * accent;
        }
        let score: [f64; 4] =
            std::array::from_fn(|p| share(&d, p) + 0.5 * share(&acc, p) + if p == prior { 0.08 } else { 0.0 });
        let (best, sure) = pick(&score, 0.15);
        // Short music has too few part changes to outvote the prior.
        (if beats >= 4 * OVERRIDE_BARS as i64 && sure >= BAR_SURE { best } else { prior }, sure)
    };
    // Shift 0 keeps the grid as it is: a hand-set one is never renumbered,
    // not even by whole bars.
    let g = if shift == 0 { *grid } else { grid.renumbered(shift as f64) };
    // The given grid's number for beat 0 of `g`: `shift`, or a whole bar off
    // where a constant grid brought beat 0 back into its first bar.
    let zero = grid.beat_at(g.time_of(0.0)).round() as i64;

    // 5. Bars. A pickup of up to 2 beats is a lead-in to bar 1; 3 make a bar.
    let first_bar = 4 * (b0 - zero + 2).div_euclid(4);
    let last_bar = 4 * (b1 - zero + 1).div_euclid(4);
    let nbars = ((last_bar - first_bar) / 4).max(0) as usize;
    if nbars < MIN_BARS {
        return None;
    }
    let bar: Vec<[f64; 4]> = (0..nbars)
        .map(|k| {
            let i = (first_bar + zero + 4 * k as i64 - lo) as usize;
            std::array::from_fn(|c| f[i..i + 4].iter().map(|v| v[c]).sum::<f64>() / 4.0)
        })
        .collect();

    // 6. Phrase phase: which bar of 8 the parts change on. The first bar
    // unless the music clearly says otherwise.
    let mut qs = [0.0; 8];
    for (k, n) in novelty(&bar, 4).iter().enumerate() {
        qs[k % 8] += n * n;
    }
    let score: [f64; 8] = std::array::from_fn(|q| share(&qs, q) + if q == 0 { 0.10 } else { 0.0 });
    let (best, phrase_sure) = pick(&score, 0.2);
    let q = if phrase_sure >= PHRASE_SURE { best } else { 0 };
    let on_phrase = |k: usize| k % 8 == q || k == 0;
    let beat_of = |k: usize| (first_bar + 4 * k as i64) as f64;
    let phrases: Vec<f64> = (0..nbars).filter(|&k| on_phrase(k)).map(beat_of).collect();

    // 7. Full bars have the sustained bass and the level of the loud parts;
    // a kick alone has a low mean, so a kick-only intro is not full. Thin
    // bars have almost no bass.
    let pct80 = |c: usize| {
        let mut v: Vec<f64> = bar.iter().map(|b| b[c]).collect();
        v.sort_by(f64::total_cmp);
        v[(v.len() - 1) * 4 / 5]
    };
    let (ref_low, ref_peak) = (pct80(0), pct80(3));
    let full: Vec<bool> = bar.iter().map(|b| b[0] >= 0.6 * ref_low && b[3] >= 0.6 * ref_peak).collect();
    let thin: Vec<bool> = bar.iter().map(|b| b[0] < 0.35 * ref_low).collect();
    let fulls = |a: usize, z: usize| full[a..z.min(nbars)].iter().filter(|&&x| x).count();
    // A part opens on its first full bar (and closes after its last) when
    // most of the 4 bars there are full: one odd bar does not end it.
    let main_k = (0..nbars).find(|&k| full[k] && fulls(k, k + 4) >= 3);
    let last_full = (0..nbars).rev().find(|&k| full[k] && fulls(k.saturating_sub(3), k + 1) >= 3);
    // A part starts on a phrase line, else on a 4-bar line, if one is near.
    let near = |k: usize, r: usize, ok: &dyn Fn(usize) -> bool| {
        (0..=r).flat_map(|d| [k.checked_sub(d), Some(k + d)]).flatten().find(|&j| j <= nbars && ok(j))
    };
    let snap = |k: usize| near(k, 2, &on_phrase).or_else(|| near(k, 1, &|j| (j + 8 - q) % 4 == 0)).unwrap_or(k);

    // 8. Sections.
    let span = |a: usize, z: usize, part: Part| Section { from: beat_of(a), to: beat_of(z), part };
    let (sections, main_at, outro_at) = match (main_k, last_full) {
        (Some(m), Some(l)) => {
            let main = Some(snap(m)).filter(|&j| j < nbars).unwrap_or(m);
            let outro_k = Some(l + 1).filter(|&o| o + 4 <= nbars);
            let outro = outro_k.map(snap).filter(|&o| o > main && o < nbars);
            let stop = outro.unwrap_or(nbars);
            // Breaks: 4 or more thin bars in a row between the main part and
            // the outro.
            let (mut breaks, mut k, till) = (Vec::new(), m, outro_k.unwrap_or(nbars));
            while k < till {
                let from = k;
                while k < till && thin[k] {
                    k += 1;
                }
                if k - from >= 4 {
                    breaks.push((snap(from), snap(k)));
                }
                k = k.max(from + 1);
            }
            let mut out = Vec::new();
            if main > 0 {
                out.push(span(0, main, Part::Intro));
            }
            let (mut at, mut part) = (main, Part::Main);
            for (a, z) in breaks {
                let (a, z) = (a.max(at), z.min(stop));
                if z <= a {
                    continue;
                }
                if a > at {
                    out.push(span(at, a, part));
                }
                out.push(span(a, z, Part::Break));
                (at, part) = (z, Part::Drop);
            }
            if stop > at {
                out.push(span(at, stop, part));
            }
            if let Some(o) = outro {
                out.push(span(o, nbars, Part::Outro));
            }
            (out, Some(beat_of(main)), outro.map(beat_of))
        }
        _ => (vec![span(0, nbars, Part::Main)], None, None),
    };

    // 9. The default cue as the deck sets it (commands.rs): the beat
    // nearest the first sound, never before the track.
    let t = g.nearest_beat(first_sound);
    let auto_cue = if t < 0.0 { t + g.beat_len() } else { t };
    let s = Structure {
        shift: shift as u8, bar_sure, phrase_sure,
        first_bar: first_bar as f64, last_bar: last_bar as f64,
        phrases, sections, main_at, outro_at,
        auto_cue, sound_end: end,
    };
    Some((g, s))
}

/// Mean band levels (0-1) between two times; outside the waveform is
/// silence.
fn level(wf: &Waveform, from: f64, to: f64) -> [f64; 4] {
    let s = (from * wf.rate).floor() as i64;
    let e = ((to * wf.rate).floor() as i64).max(s + 1);
    let n = wf.bins() as i64;
    let mut sum = [0.0; 4];
    for px in wf.data[s.clamp(0, n) as usize * 4..e.clamp(0, n) as usize * 4].chunks_exact(4) {
        for (a, &v) in sum.iter_mut().zip(px) {
            *a += v as f64;
        }
    }
    sum.map(|v| v / 255.0 / (e - s) as f64)
}

/// How much the mean level of the next `w` steps differs from the last `w`,
/// at each step. Windows stop at the ends; under 2 steps on a side is no
/// change.
fn novelty(x: &[[f64; 4]], w: usize) -> Vec<f64> {
    let mut pre = vec![[0.0; 4]; x.len() + 1];
    for (i, v) in x.iter().enumerate() {
        pre[i + 1] = std::array::from_fn(|c| pre[i][c] + v[c]);
    }
    let mean = |a: usize, z: usize| -> [f64; 4] { std::array::from_fn(|c| (pre[z][c] - pre[a][c]) / (z - a) as f64) };
    (0..x.len())
        .map(|k| {
            let (a, z) = (k.saturating_sub(w), (k + w).min(x.len()));
            if k - a < 2 || z - k < 2 {
                return 0.0;
            }
            let (before, after) = (mean(a, k), mean(k, z));
            (0..4).map(|c| W[c] * (after[c] - before[c]).abs()).sum()
        })
        .collect()
}

/// `x[i]`'s share of the sum (an even share if there is nothing).
fn share(x: &[f64], i: usize) -> f64 {
    let sum: f64 = x.iter().sum();
    if sum > 0.0 { x[i] / sum } else { 1.0 / x.len() as f64 }
}

/// The best score, and how far it leads the next, as a 0-1 sureness where
/// `scale` is a clear lead.
fn pick(score: &[f64], scale: f64) -> (usize, f32) {
    let best = (0..score.len()).fold(0, |b, i| if score[i] > score[b] { i } else { b });
    let second = (0..score.len()).filter(|&i| i != best).map(|i| score[i]).fold(f64::MIN, f64::max);
    (best, ((score[best] - second) / scale).clamp(0.0, 1.0) as f32)
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;
    use std::sync::OnceLock;

    use super::*;
    use crate::analysis::bpm::tests::{played, synth_beat};
    use crate::analysis::{analyze_mono, Analysis, Analyzer};
    use Part::*;

    /// What plays on one beat.
    #[derive(Clone, Copy, Default)]
    struct Mix { kick: bool, hats: bool, bass: bool, crash: bool, chord: Option<usize>, gain: f64 }

    /// A minor and F major, around middle C.
    const CHORDS: [[f64; 3]; 2] = [[220.0, 261.63, 329.63], [174.61, 220.0, 261.63]];

    /// Adds `f(seconds since at, seconds)` to `out` for `len` seconds from `at`.
    fn add(out: &mut [f32], sr: u32, at: f64, len: f64, mut f: impl FnMut(f64, f64) -> f64) {
        let start = (at * sr as f64) as usize;
        for (i, x) in out.iter_mut().enumerate().skip(start).take((len * sr as f64) as usize) {
            let t = i as f64 / sr as f64;
            *x += f(t - at, t) as f32;
        }
    }

    /// A track on the beats at `times`, playing `mix(beat)`: a kick (a sine
    /// falling to 60 Hz), off-beat hats and a crash (noise bursts, all
    /// highs), a sustained 55 Hz bass and chords.
    fn song(times: &[f64], sr: u32, mix: impl Fn(usize) -> Mix) -> Vec<f32> {
        let mut out = vec![0f32; ((times[times.len() - 1] + 2.0) * sr as f64) as usize];
        let mut seed = 4242u32;
        let mut hiss = move || {
            let mut white = || {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed >> 9) as f64 / (1 << 23) as f64 - 1.0
            };
            white() - white()
        };
        for (k, &t) in times.iter().enumerate() {
            let len = if k + 1 < times.len() { times[k + 1] - t } else { t - times[k - 1] };
            let m = mix(k);
            if m.kick {
                // 150 Hz falling to 60 Hz: the phase of 60 + 90·e^(-40x).
                let phase = |x: f64| TAU * (60.0 * x + 2.25 * (1.0 - (-40.0 * x).exp()));
                add(&mut out, sr, t, 0.2, |x, _| m.gain * 0.8 * phase(x).sin() * (-18.0 * x).exp());
            }
            if m.hats {
                add(&mut out, sr, t + len / 2.0, 0.03, |x, _| m.gain * 0.2 * hiss() * (-x / 0.006).exp());
            }
            if m.crash {
                add(&mut out, sr, t, 1.2, |x, _| m.gain * 0.3 * hiss() * (-x / 0.3).exp());
            }
            if m.bass {
                add(&mut out, sr, t, len, |_, at| m.gain * 0.3 * (TAU * 55.0 * at).sin());
            }
            if let Some(c) = m.chord {
                add(&mut out, sr, t, len, |_, at| m.gain * 0.05 * CHORDS[c].iter().map(|f| (TAU * f * at).sin()).sum::<f64>());
            }
        }
        out
    }

    /// The club track's beats: 1 s of silence, 2 pickup beats and 56 bars.
    fn club_beats(bpm_at: impl Fn(f64) -> f64) -> Vec<f64> {
        let mut times = played(1.0, 1000.0, bpm_at);
        times.truncate(2 + 56 * 4);
        times
    }

    /// Two kick-only pickup beats, then intro 8 bars (kick and hats), main
    /// 16 (everything), break 8 (chords only), drop 16 (everything, +3 dB)
    /// and outro 8 (kick and hats). A crash opens every 8 bars with drums.
    fn club(k: usize) -> Mix {
        let (bar, one) = ((k as i64 - 2).div_euclid(4), (k as i64 - 2).rem_euclid(4) == 0);
        let chord = Some(bar.rem_euclid(2) as usize);
        let drums = Mix { kick: true, hats: true, crash: one && bar % 8 == 0, gain: 1.0, ..Mix::default() };
        match bar {
            -1 => Mix { kick: true, gain: 1.0, ..Mix::default() },
            8..=23 => Mix { bass: true, chord, ..drums },
            24..=31 => Mix { chord, gain: 1.0, ..Mix::default() },
            32..=47 => Mix { bass: true, chord, gain: 1.41, ..drums },
            _ => drums,
        }
    }

    /// Beat times, audio and its analysis.
    type Song = (Vec<f64>, Vec<f32>, (Analysis, Waveform));

    /// The club track at 44.1 kHz, made once.
    fn club44() -> &'static Song {
        static SONG: OnceLock<Song> = OnceLock::new();
        SONG.get_or_init(|| {
            let times = club_beats(|_| 124.0);
            let audio = song(&times, 44100, club);
            let a = analyze_mono(&audio, 44100);
            (times, audio, a)
        })
    }

    fn of(a: &(Analysis, Waveform)) -> (Beatgrid, Structure) {
        analyse(&a.0.grid.expect("a grid"), &a.1, a.0.first_sound, false).expect("a structure")
    }

    /// Sections and phrases in bars from the first bar.
    fn bars(s: &Structure) -> (Vec<(Part, f64, f64)>, Vec<f64>) {
        let bar = |b: f64| (b - s.first_bar) / 4.0;
        (s.sections.iter().map(|x| (x.part, bar(x.from), bar(x.to))).collect(), s.phrases.iter().map(|&p| bar(p)).collect())
    }

    const CLUB: [(Part, f64, f64); 5] = [(Intro, 0.0, 8.0), (Main, 8.0, 24.0), (Break, 24.0, 32.0), (Drop, 32.0, 48.0), (Outro, 48.0, 56.0)];

    #[test]
    fn a_club_track_has_its_bars_phrases_and_sections() {
        let (times, _, a) = club44();
        let (g, s) = of(a);
        // Bar 1 comes after the two pickup beats, which open no bar.
        assert!((g.time_of(s.first_bar) - times[2]).abs() < 0.015, "bar 1 at {} s, not {} s", g.time_of(s.first_bar), times[2]);
        assert_eq!(s.first_bar.rem_euclid(4.0), 0.0);
        let bar = |n: f64| s.first_bar + 4.0 * n;
        assert_eq!((s.main_at, s.outro_at, s.last_bar), (Some(bar(8.0)), Some(bar(48.0)), bar(56.0)), "{s:?}");
        assert_eq!((s.intro_bars(), s.outro_bars()), (Some(8.0), Some(8.0)));
        let (parts, phrases) = bars(&s);
        assert_eq!(parts, CLUB);
        assert_eq!(phrases, [0.0, 8.0, 16.0, 24.0, 32.0, 40.0, 48.0]);
        assert!(s.bar_sure >= BAR_SURE && s.phrase_sure >= PHRASE_SURE, "{} {}", s.bar_sure, s.phrase_sure);
        // The deck's cue: the first pickup beat. The sound ends in the last beat.
        let last = times[times.len() - 1];
        assert!((s.auto_cue - times[0]).abs() < 0.015, "{}", s.auto_cue);
        assert!(s.sound_end > last && s.sound_end < last + 60.0 / 124.0, "{} after {last}", s.sound_end);
        // A last kick and crash on the next one, ringing out, adds no bar.
        let mut more = times.clone();
        more.push(2.0 * last - times[times.len() - 2]);
        assert_eq!(bars(&of(&analyze_mono(&song(&more, 44100, club), 44100)).1), (parts, phrases));
    }

    #[test]
    fn the_structure_is_the_same_at_any_sample_rate() {
        let (times, _, a44) = club44();
        let (g44, s44) = of(a44);
        let (g48, s48) = of(&analyze_mono(&song(times, 48000, club), 48000));
        assert_eq!(bars(&s48), bars(&s44));
        let (t44, t48) = (g44.time_of(s44.first_bar), g48.time_of(s48.first_bar));
        assert!((t44 - t48).abs() < 0.015 && (t48 - times[2]).abs() < 0.015, "bar 1 at {t44} s and {t48} s");
    }

    #[test]
    fn pieces_give_the_same_structure() {
        let (_, audio, whole) = club44();
        let mut a = Analyzer::new(44100);
        let (mut at, mut k) = (0, 0);
        while at < audio.len() {
            let next = (at + [1, 7, 1000][k % 3]).min(audio.len());
            a.push(&audio[at..next]);
            (at, k) = (next, k + 1);
        }
        assert_eq!(of(&a.finish()), of(whole));
    }

    #[test]
    fn a_floating_grid_gets_the_same_bars() {
        let times = club_beats(|t| 120.0 + 6.0 * t / 110.0);
        let (g, s) = of(&analyze_mono(&song(&times, 44100, club), 44100));
        assert!(g.is_floating(), "one tempo: {}", g.bpm);
        assert_eq!(bars(&s).0, CLUB);
        // Every part starts on its bar, by time, and the last bar ends with
        // the last beat.
        let beats = [0, 32, 96, 128, 192, 223].map(|b| (b, s.first_bar + b as f64));
        for (b, at) in beats {
            let (t, want) = (g.time_of(at), times[2 + b]);
            assert!((t - want).abs() < 0.015, "beat {b} from bar 1 at {t} s, not {want} s");
        }
        assert_eq!(s.last_bar, s.first_bar + 224.0);
    }

    #[test]
    fn a_grid_set_by_hand_keeps_its_bars() {
        let (_, _, (a, wf)) = club44();
        // Bars a beat off what we would choose, as a DJ might want them.
        let hand = a.grid.unwrap().renumbered(1.0);
        assert_ne!(analyse(&hand, wf, a.first_sound, false).unwrap().0, hand);
        let (g, s) = analyse(&hand, wf, a.first_sound, true).unwrap();
        assert_eq!((g, s.shift, s.bar_sure), (hand, 0, 1.0));
        assert_eq!(s.first_bar.rem_euclid(4.0), 0.0);
        assert!(s.sections.windows(2).all(|w| w[0].to == w[1].from) && s.sections.iter().all(|x| x.from.rem_euclid(4.0) == 0.0));
    }

    #[test]
    fn a_late_phrase_start_is_found() {
        // 32 bars at 120 BPM (2 s a bar, 300 bins): quiet, loud, thin, loud
        // and quiet again, changing at bars 4, 12, 20 and 28.
        let data: Vec<u8> = (0..32 * 300)
            .flat_map(|i| {
                let (low, peak) = match i / 300 { 4..=11 | 20..=27 => (200, 220), 12..=19 => (40, 120), _ => (90, 160) };
                [low, 60, 60, peak]
            })
            .collect();
        let wf = Waveform { rate: 150.0, data };
        let (_, s) = analyse(&Beatgrid::new(120.0, 0.0), &wf, 0.0, true).unwrap();
        assert!(s.phrase_sure >= PHRASE_SURE, "{}", s.phrase_sure);
        // Phrases from bar 4 on, and the first bar.
        assert_eq!(bars(&s).1, [0.0, 4.0, 12.0, 20.0, 28.0]);
        assert_eq!(bars(&s).0, [(Intro, 0.0, 4.0), (Main, 4.0, 12.0), (Break, 12.0, 20.0), (Drop, 20.0, 28.0), (Outro, 28.0, 32.0)]);
    }

    #[test]
    fn a_flat_track_has_one_main_part() {
        let sr = 44100;
        let (a, wf) = analyze_mono(&synth_beat(124.0, 0.3, 150.0, sr), sr);
        let (g, s) = of(&(a, wf));
        assert_eq!(bars(&s).0, [(Main, 0.0, (s.last_bar - s.first_bar) / 4.0)]);
        assert_eq!((s.main_at, s.outro_at, s.intro_bars()), (Some(s.first_bar), None, None));
        // Nothing says otherwise, so the first beat opens bar 1.
        assert!((g.time_of(s.first_bar) - 0.3).abs() < 0.015, "bar 1 at {} s", g.time_of(s.first_bar));
    }

    #[test]
    fn short_or_silent_music_has_no_structure() {
        let sr = 44100;
        let silent = analyze_mono(&vec![0.0; sr as usize * 60], sr).1;
        assert_eq!(silent.sound_end(), None);
        assert!(analyse(&Beatgrid::new(124.0, 0.0), &silent, 0.0, false).is_none());
        // 15 bars.
        let (a, wf) = analyze_mono(&synth_beat(124.0, 0.0, 15.0 * 4.0 * 60.0 / 124.0, sr), sr);
        assert!(analyse(&a.grid.unwrap(), &wf, a.first_sound, false).is_none());
        // Long enough, but at no tempo a track has.
        let (a, wf) = analyze_mono(&synth_beat(124.0, 0.0, 60.0, sr), sr);
        assert!(analyse(&a.grid.unwrap(), &wf, a.first_sound, false).is_some());
        assert!(analyse(&Beatgrid::new(300.0, 0.0), &wf, a.first_sound, false).is_none());
    }

    #[test]
    fn a_fade_out_is_an_outro() {
        // 48 bars of everything; the last 16 fade out.
        let times: Vec<f64> = played(0.5, 1000.0, |_| 124.0).into_iter().take(48 * 4).collect();
        let fade = |k: usize| {
            let gain = (1.0 - (k as f64 - 32.0 * 4.0) / 64.0).min(1.0);
            Mix { kick: true, hats: true, bass: true, crash: k.is_multiple_of(32), chord: Some(k / 4 % 2), gain }
        };
        let (g, s) = of(&analyze_mono(&song(&times, 44100, fade), 44100));
        let bar = |b: f64| (b - s.first_bar) / 4.0;
        assert!((g.time_of(s.first_bar) - 0.5).abs() < 0.015);
        let outro = bar(s.outro_at.expect("an outro"));
        assert!((32.0..=40.0).contains(&outro), "the outro starts at bar {outro}");
        assert_eq!(s.sections.iter().map(|x| x.part).collect::<Vec<_>>(), [Main, Outro]);
        assert_eq!(s.sections[1].to, s.last_bar);
    }
}
