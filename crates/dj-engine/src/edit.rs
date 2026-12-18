//! Track edits (the track cleaner): stretches cut out, played several
//! times, or censored (backwards, without the voice, or silent). The
//! original stays as it is: an edit is a list of these, and a new file
//! is made from it.

use serde::{Deserialize, Serialize};

/// Shortest stretch an edit may cover, in seconds.
pub const MIN_LEN: f64 = 0.05;
/// Most times a stretch may play.
pub const MAX_TIMES: u32 = 16;
/// Half the crossfade at every jump, in seconds: no clicks, and the beat
/// stays where it was (nothing is shortened).
const HALF_FADE: f64 = 0.005;

/// How a censored stretch sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Hide {
    /// Backwards.
    Reverse,
    /// The music without the voice.
    Voice,
    Silence,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum EditKind {
    Cut,
    /// Played `times` times in all.
    Repeat { times: u32 },
    Censor { how: Hide },
}

/// One edit: a stretch of the original, in seconds.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Edit {
    pub start: f64,
    pub end: f64,
    #[serde(flatten)]
    pub kind: EditKind,
}

/// The edits in order, inside the track, not overlapping; or why not.
pub fn check(edits: &[Edit], duration: f64) -> Result<Vec<Edit>, String> {
    let mut out: Vec<Edit> = Vec::with_capacity(edits.len());
    for e in edits {
        if !(e.start.is_finite() && e.end.is_finite()) {
            return Err("Неверное время правки".into());
        }
        let mut e = *e;
        e.start = e.start.max(0.0);
        e.end = e.end.min(duration);
        if e.end - e.start < MIN_LEN {
            return Err(format!("Правка на {} слишком короткая", clock(e.start)));
        }
        if let EditKind::Repeat { times } = &mut e.kind {
            *times = (*times).clamp(2, MAX_TIMES);
        }
        out.push(e);
    }
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    for w in out.windows(2) {
        if w[1].start < w[0].end - 1e-9 {
            return Err(format!("Правки на {} и {} заходят друг на друга", clock(w[0].start), clock(w[1].start)));
        }
    }
    Ok(out)
}

fn clock(t: f64) -> String {
    let t = t.max(0.0);
    format!("{}:{:04.1}", (t / 60.0) as u32, t % 60.0)
}

/// Where a moment of the original lands in the edit (`edits` checked):
/// `None` if it is cut out; in a repeated stretch, its first time.
pub fn map(edits: &[Edit], t: f64) -> Option<f64> {
    map_all(edits, t).first().copied()
}

/// Every time a moment of the original plays in the edit: none if it is
/// cut out, several in a repeated stretch.
pub fn map_all(edits: &[Edit], t: f64) -> Vec<f64> {
    let mut shift = 0.0;
    for e in edits {
        if t < e.start {
            break;
        }
        let len = e.end - e.start;
        match e.kind {
            EditKind::Cut if t < e.end => return Vec::new(),
            EditKind::Cut => shift -= len,
            EditKind::Repeat { times } if t < e.end => return (0..times).map(|k| t + shift + k as f64 * len).collect(),
            EditKind::Repeat { times } => shift += (times - 1) as f64 * len,
            EditKind::Censor { .. } => {}
        }
    }
    vec![t + shift]
}

/// How long the edit plays.
pub fn length(edits: &[Edit], duration: f64) -> f64 {
    let mut len = duration;
    for e in edits {
        match e.kind {
            EditKind::Cut => len -= e.end - e.start,
            EditKind::Repeat { times } => len += (times - 1) as f64 * (e.end - e.start),
            EditKind::Censor { .. } => {}
        }
    }
    len.max(0.0)
}

/// Where a piece of the edit comes from.
enum Fill {
    /// The original from this frame on.
    Forward(usize),
    /// The original backwards, from the end of the piece.
    Backward(usize),
    Silent,
    /// Its own frames (the music without the voice), `at` frames into the
    /// buffer where the piece begins: the buffer reaches a little either
    /// side, for the crossfades.
    Own { data: Vec<f32>, at: usize },
}

struct Piece {
    fill: Fill,
    len: usize,
}

impl Piece {
    /// Frame `k` of the piece; `k` may run a little before or past it
    /// (what would have played there, for a crossfade).
    fn frame(&self, src: &[f32], k: isize) -> (f32, f32) {
        let at = |i: isize, d: &[f32]| {
            if i < 0 || (i as usize) * 2 + 1 >= d.len() {
                (0.0, 0.0)
            } else {
                (d[i as usize * 2], d[i as usize * 2 + 1])
            }
        };
        match &self.fill {
            Fill::Forward(s) => at(*s as isize + k, src),
            Fill::Backward(s) => at(*s as isize + self.len as isize - 1 - k, src),
            Fill::Silent => (0.0, 0.0),
            Fill::Own { data, at: off } => at(*off as isize + k, data),
        }
    }

    /// `next` carries on where this one stops (no jump to smooth).
    fn runs_into(&self, next: &Piece) -> bool {
        matches!((&self.fill, &next.fill), (Fill::Forward(a), Fill::Forward(b)) if a + self.len == *b)
    }
}

/// The edited track: `src` interleaved L/R at `rate`, `edits` checked.
/// `without_voice(a, b)` gives frames [a, b) of the music without the
/// voice (`None`: silence instead).
pub fn render(src: &[f32], rate: u32, edits: &[Edit], without_voice: &mut dyn FnMut(usize, usize) -> Option<Vec<f32>>) -> Vec<f32> {
    let frames = src.len() / 2;
    let at = |t: f64| ((t * rate as f64).round().max(0.0) as usize).min(frames);
    let half = ((HALF_FADE * rate as f64).round() as usize).max(1);
    let mut pieces = Vec::new();
    let mut cursor = 0;
    for e in edits {
        let (a, b) = (at(e.start), at(e.end));
        if a > cursor {
            pieces.push(Piece { fill: Fill::Forward(cursor), len: a - cursor });
        }
        let len = b.saturating_sub(a.max(cursor));
        let a = a.max(cursor);
        if len > 0 {
            match e.kind {
                EditKind::Cut => {}
                EditKind::Repeat { times } => {
                    for _ in 0..times {
                        pieces.push(Piece { fill: Fill::Forward(a), len });
                    }
                }
                EditKind::Censor { how: Hide::Reverse } => pieces.push(Piece { fill: Fill::Backward(a), len }),
                EditKind::Censor { how: Hide::Silence } => pieces.push(Piece { fill: Fill::Silent, len }),
                EditKind::Censor { how: Hide::Voice } => {
                    let (from, to) = (a.saturating_sub(half), (b + half).min(frames));
                    let fill = match without_voice(from, to) {
                        Some(data) if data.len() == (to - from) * 2 => Fill::Own { data, at: a - from },
                        _ => Fill::Silent,
                    };
                    pieces.push(Piece { fill, len });
                }
            }
        }
        cursor = cursor.max(b);
    }
    if frames > cursor {
        pieces.push(Piece { fill: Fill::Forward(cursor), len: frames - cursor });
    }

    let total: usize = pieces.iter().map(|p| p.len).sum();
    let mut out = vec![0.0f32; total * 2];
    let mut p = 0;
    for piece in &pieces {
        for k in 0..piece.len {
            let (l, r) = piece.frame(src, k as isize);
            out[(p + k) * 2] = l;
            out[(p + k) * 2 + 1] = r;
        }
        p += piece.len;
    }
    // Every jump: what was playing fades out as what comes fades in,
    // around the join, so nothing moves.
    let mut p = 0;
    for w in pieces.windows(2) {
        let (a, b) = (&w[0], &w[1]);
        p += a.len;
        if a.runs_into(b) {
            continue;
        }
        let h = half as isize;
        for k in -h..h {
            let i = p as isize + k;
            if i < 0 || i as usize >= total {
                continue;
            }
            let x = (k + h) as f32 / (2 * h) as f32 * std::f32::consts::FRAC_PI_2;
            let (fo, fi) = (x.cos(), x.sin());
            let (al, ar) = a.frame(src, a.len as isize + k);
            let (bl, br) = b.frame(src, k);
            out[i as usize * 2] = al * fo + bl * fi;
            out[i as usize * 2 + 1] = ar * fo + br * fi;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(start: f64, end: f64) -> Edit {
        Edit { start, end, kind: EditKind::Cut }
    }

    #[test]
    fn edits_are_checked_and_moments_move() {
        let edits = [
            Edit { start: 10.0, end: 12.0, kind: EditKind::Repeat { times: 3 } },
            cut(2.0, 4.0),
            Edit { start: 20.0, end: 20.5, kind: EditKind::Censor { how: Hide::Reverse } },
        ];
        let e = check(&edits, 100.0).unwrap();
        assert_eq!(e[0], cut(2.0, 4.0));
        assert_eq!(length(&e, 100.0), 100.0 - 2.0 + 4.0);
        assert_eq!(map(&e, 1.0), Some(1.0));
        assert_eq!(map(&e, 3.0), None, "cut out");
        assert_eq!(map(&e, 5.0), Some(3.0));
        assert_eq!(map(&e, 11.0), Some(9.0), "its first time");
        assert_eq!(map(&e, 12.0), Some(14.0), "after the repeats");
        assert_eq!(map(&e, 20.25), Some(22.25), "censored: same place");
        assert_eq!(map_all(&e, 11.0), [9.0, 11.0, 13.0], "each time it plays");
        assert!(map_all(&e, 3.0).is_empty());
        assert!(check(&[cut(1.0, 3.0), cut(2.0, 4.0)], 10.0).unwrap_err().contains("заходят"));
        assert!(check(&[cut(1.0, 1.01)], 10.0).is_err());
        // Past the end: up to the end.
        assert_eq!(check(&[cut(8.0, 12.0)], 10.0).unwrap()[0].end, 10.0);
        let r = check(&[Edit { start: 0.0, end: 1.0, kind: EditKind::Repeat { times: 99 } }], 10.0).unwrap();
        assert_eq!(r[0].kind, EditKind::Repeat { times: MAX_TIMES });
        // Kept as the window writes it.
        let json = serde_json::to_string(&edits[2]).unwrap();
        assert_eq!(json, r#"{"start":20.0,"end":20.5,"kind":"censor","how":"reverse"}"#);
        let back: Edit = serde_json::from_str(r#"{"start":1,"end":2,"kind":"repeat","times":2}"#).unwrap();
        assert_eq!(back.kind, EditKind::Repeat { times: 2 });
    }

    /// A ramp: frame i holds i (left) and -i (right), scaled.
    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| [i as f32 / 1000.0, -(i as f32) / 1000.0]).collect()
    }

    #[test]
    fn cut_repeat_and_censor_land_where_they_should() {
        let rate = 1000;
        let src = ramp(1000);
        let left = |out: &[f32], i: usize| out[i * 2] * 1000.0;
        let none = &mut |_: usize, _: usize| None;

        // Cut 0.2–0.4 s: 800 frames; after the join, frame 400 follows 199.
        let out = render(&src, rate, &[cut(0.2, 0.4)], none);
        assert_eq!(out.len(), 800 * 2);
        assert_eq!(left(&out, 100), 100.0);
        assert_eq!(left(&out, 250), 450.0);
        // Around the join, a blend of both sides, never a jump of 200.
        for i in 195..205 {
            assert!((left(&out, i) - left(&out, i - 1)).abs() < 120.0, "smooth at {i}");
        }

        // Played three times: 0.5–0.6 s three times over.
        let rep = [Edit { start: 0.5, end: 0.6, kind: EditKind::Repeat { times: 3 } }];
        let out = render(&src, rate, &rep, none);
        assert_eq!(out.len(), 1200 * 2);
        assert_eq!(left(&out, 550), 550.0);
        assert_eq!(left(&out, 650), 550.0, "second time");
        assert_eq!(left(&out, 750), 550.0, "third time");
        assert_eq!(left(&out, 850), 650.0, "and on");

        // Backwards, silent, without the voice: same length.
        let back = [Edit { start: 0.1, end: 0.2, kind: EditKind::Censor { how: Hide::Reverse } }];
        let out = render(&src, rate, &back, none);
        assert_eq!(out.len(), 1000 * 2);
        assert_eq!(left(&out, 120), 179.0);
        assert_eq!(left(&out, 180), 119.0);
        let quiet = [Edit { start: 0.1, end: 0.2, kind: EditKind::Censor { how: Hide::Silence } }];
        let out = render(&src, rate, &quiet, none);
        assert_eq!(left(&out, 150), 0.0);
        assert_eq!(left(&out, 250), 250.0);
        let voice = [Edit { start: 0.1, end: 0.2, kind: EditKind::Censor { how: Hide::Voice } }];
        let mut asked = None;
        let out = render(&src, rate, &voice, &mut |a, b| {
            asked = Some((a, b));
            Some(vec![0.5; (b - a) * 2])
        });
        assert_eq!(asked, Some((95, 205)), "a little either side, for the fades");
        assert_eq!(out[150 * 2], 0.5);
        assert_eq!(left(&out, 300), 300.0);
    }
}
