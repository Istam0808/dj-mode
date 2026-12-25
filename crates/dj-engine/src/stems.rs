//! Stems: the track split into vocal, melody, bass, kick and hi-hat, from
//! its own spectrum, with no neural network and nothing to download. (A
//! voice found by the optional one, [`crate::vocal`], can take the place of
//! the vocal; the rest is then split the same way.)
//!
//! Each short slice of the track (about 90 ms, overlapping by three
//! quarters) is split into what holds steady over time (harmonic: voices,
//! chords, bass) and what is brief and broad (percussive: drums), by median
//! filtering across time and across frequency. The harmonic part goes to
//! the bass below about 170 Hz; above, what sits in the middle between the
//! speakers in the voice's range goes to the vocal, the rest to the melody.
//! The percussive part goes to the kick below about 180 Hz, the rest (hats,
//! snares, claps) to the hi-hat.
//!
//! Rougher than a trained model: the vocal keeps some of whatever else
//! plays in the middle (all of it, in a mono track), and a kick's long
//! low tail may sound with the bass. In return it takes seconds and works
//! on any machine.
//!
//! The parts add up to the track exactly. Four are kept, at 16 bits; the
//! hi-hat is what is left. With every part on, a deck plays the track
//! itself.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::analysis::waveform;
use crate::track::{Track, View};

pub const STEMS: usize = 5;
/// In order: vocal, melody, bass, kick, hi-hat.
pub const NAMES: [&str; STEMS] = ["vocal", "melody", "bass", "kick", "hihat"];
pub const HIHAT: usize = 4;
/// Parts stored; the last one is the rest.
const KEPT: usize = 4;
/// Full scale of the 16-bit parts (a part can peak above the mix).
pub(crate) const SCALE: f32 = 2.0;
/// Frames either side for the median across time.
const TIME_REACH: isize = 10;
/// Bins either side for the median across frequency.
const FREQ_REACH: usize = 15;
/// Longer tracks (DJ mixes) are not split: a part takes as much memory as
/// half the track, and these play from disk anyway.
pub const MAX_SECS: f64 = crate::track::STREAM_AFTER_SECS;

pub struct Stems {
    /// The track these come from.
    pub track_id: u64,
    pub frames: usize,
    /// Interleaved L/R, at [`SCALE`]: vocal, melody, bass, kick.
    data: [Vec<i16>; KEPT],
}

impl Stems {
    /// The voice alone, interleaved, at the parts' own scale: what
    /// [`separate_with_vocal`] takes back.
    pub fn vocal(&self) -> &[i16] {
        &self.data[VOCAL]
    }

    /// Memory held, in bytes.
    pub fn bytes(&self) -> usize {
        self.data.iter().map(|d| d.len() * 2).sum()
    }

    #[inline]
    fn part(&self, k: usize, i: usize) -> (f32, f32) {
        let d = &self.data[k];
        (from_i16(d[i * 2]), from_i16(d[i * 2 + 1]))
    }

    /// One part alone, `frames * 2` interleaved (for tests and export).
    pub fn render(&self, track: &Track, k: usize) -> Vec<f32> {
        let mut gains = [0.0; STEMS];
        gains[k] = 1.0;
        let src = Source::new(track, Some(self), gains);
        (0..self.frames as isize).flat_map(|i| <[f32; 2]>::from(src.frame(i))).collect()
    }

    /// How loud every part gets in each bin of the track's `Waveform`, for
    /// drawing: [`STEMS`] bytes a bin in [`NAMES`] order, 0-255 against the
    /// track's loudest peak (both channels together, as the waveform is).
    pub fn envelopes(&self, track: &Track) -> Vec<u8> {
        let hop = waveform::hop(track.sample_rate);
        let view = track.view();
        let mut peak = 1e-6f32;
        let mut raw: Vec<[f32; STEMS]> = Vec::with_capacity(self.frames.div_ceil(hop));
        for start in (0..self.frames).step_by(hop) {
            let mut top = [0.0f32; STEMS];
            for i in start..(start + hop).min(self.frames) {
                let (l, r) = view.frame(i as isize);
                let mut rest = (l + r) * 0.5;
                peak = peak.max(rest.abs());
                for (k, t) in top[..KEPT].iter_mut().enumerate() {
                    let (l, r) = self.part(k, i);
                    let x = (l + r) * 0.5;
                    *t = t.max(x.abs());
                    rest -= x;
                }
                top[HIHAT] = top[HIHAT].max(rest.abs());
            }
            raw.push(top);
        }
        raw.iter().flatten().map(|v| ((v / peak).min(1.0) * 255.0).round() as u8).collect()
    }
}

/// How loud each part plays, 0…1, in [`NAMES`] order.
pub type Gains = [f32; STEMS];
/// The voice's place in [`Gains`].
pub const VOCAL: usize = 0;
pub const ALL_ON: Gains = [1.0; STEMS];

/// A track as a deck reads it: the track itself, or its parts mixed.
pub(crate) struct Source<'a> {
    view: View<'a>,
    /// The parts, what each adds over the rest, and the level of the rest.
    mix: Option<(&'a Stems, [f32; KEPT], f32)>,
}

impl<'a> Source<'a> {
    /// The parts are used only if they belong to `track` and some are not
    /// fully on.
    pub fn new(track: &'a Track, stems: Option<&'a Stems>, gains: Gains) -> Source<'a> {
        let mix = stems.filter(|s| s.track_id == track.id && s.frames == track.frames() && gains != ALL_ON).map(|s| {
            let rest = gains[HIHAT];
            (s, std::array::from_fn(|k| gains[k] - rest), rest)
        });
        Source { view: track.view(), mix }
    }

    /// Stereo frame `i`, or silence outside the track.
    #[inline]
    pub fn frame(&self, i: isize) -> (f32, f32) {
        let (l, r) = self.view.frame(i);
        let Some((s, w, rest)) = self.mix else { return (l, r) };
        if i < 0 || i as usize >= s.frames {
            return (0.0, 0.0);
        }
        // The track is the sum of the parts: the rest at its level, and
        // each kept part at the difference.
        let (mut ol, mut or) = (l * rest, r * rest);
        for (k, &wk) in w.iter().enumerate() {
            if wk != 0.0 {
                let (pl, pr) = s.part(k, i as usize);
                ol += wk * pl;
                or += wk * pr;
            }
        }
        (ol, or)
    }
}

// ----------------------------------------------------------- splitting --

/// A split under way: how far it got; set `cancel` to give up.
#[derive(Default)]
pub struct Job {
    pub(crate) done: AtomicUsize,
    total: AtomicUsize,
    pub cancel: AtomicBool,
}

impl Job {
    /// Counts from nothing to `total`: a job may go on to a second piece of
    /// work.
    pub(crate) fn begin(&self, total: usize) {
        self.done.store(0, Ordering::Relaxed);
        self.total.store(total, Ordering::Relaxed);
    }

    /// 0…1.
    pub fn progress(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 {
            0.0
        } else {
            (self.done.load(Ordering::Relaxed) as f32 / total as f32).min(1.0)
        }
    }
}

struct Params {
    n: usize,
    hop: usize,
    bins: usize,
    window: Vec<f32>,
    /// Per bin: share of the harmonic part that is bass, of the
    /// percussive part that is kick, and how much the vocal range covers.
    bass: Vec<f32>,
    kick: Vec<f32>,
    voice: Vec<f32>,
}

impl Params {
    fn new(sample_rate: u32) -> Params {
        // About 90 ms whatever the rate.
        let n = if sample_rate > 64_000 { 8192 } else { 4096 };
        let hop = n / 4;
        let bins = n / 2 + 1;
        // Square root of a periodic Hann, before and after: the four
        // overlapping windows add up to 2.
        let window = (0..n).map(|i| (0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / n as f32).cos()).sqrt()).collect();
        let hz = |k: usize| k as f32 * sample_rate as f32 / n as f32;
        let low = |f: f32, fc: f32, order: i32| 1.0 / (1.0 + (f / fc).powi(order));
        let bass = (0..bins).map(|k| low(hz(k), 170.0, 6)).collect();
        let kick = (0..bins).map(|k| low(hz(k), 180.0, 4)).collect();
        let voice = (0..bins).map(|k| (1.0 - low(hz(k), 180.0, 4)) * low(hz(k), 7500.0, 4)).collect();
        Params { n, hop, bins, window, bass, kick, voice }
    }
}

/// Split `track`, on up to `threads` threads. `None` if cancelled.
pub fn separate(track: &Track, threads: usize, job: &Job) -> Option<Stems> {
    split(track, None, threads, job)
}

/// The same around a voice already found ([`crate::vocal`], or
/// [`Stems::vocal`] kept from before): it becomes the vocal as it is, and
/// what is left of the track is split into the other parts. `None` if
/// cancelled, or if the voice is not as long as the track.
pub fn separate_with_vocal(track: &Track, vocal: Vec<i16>, threads: usize, job: &Job) -> Option<Stems> {
    if vocal.len() != track.frames() * 2 {
        return None;
    }
    split(track, Some(vocal), threads, job)
}

fn split(track: &Track, voice: Option<Vec<i16>>, threads: usize, job: &Job) -> Option<Stems> {
    let p = Params::new(track.sample_rate);
    let frames = track.frames();
    // The part a given voice takes the place of stays empty until the end.
    let first = usize::from(voice.is_some());
    let mut data: [Vec<i16>; KEPT] = std::array::from_fn(|k| vec![0i16; if k < first { 0 } else { frames * 2 }]);
    if frames > 0 {
        let seg = frames.div_ceil(threads.clamp(1, 64)).max(p.hop);
        let ranges: Vec<(usize, usize)> = (0..frames).step_by(seg).map(|x0| (x0, (x0 + seg).min(frames))).collect();
        job.begin(ranges.iter().map(|&(a, b)| centres(&p, a, b).count()).sum());
        let mut planner = FftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(p.n);
        let inv = planner.plan_fft_inverse(p.n);
        std::thread::scope(|sc| {
            let mut chunks: Vec<_> = data.iter_mut().map(|d| d.chunks_mut(seg * 2)).collect();
            for &(x0, x1) in &ranges {
                let out: Vec<(usize, &mut [i16])> = chunks.iter_mut().enumerate().filter_map(|(k, c)| Some((k, c.next()?))).collect();
                let (p, fwd, inv, voice) = (&p, fwd.clone(), inv.clone(), voice.as_deref());
                sc.spawn(move || split_range(track, voice, p, x0, x1, out, fwd, inv, job));
            }
        });
        if job.cancel.load(Ordering::Relaxed) {
            return None;
        }
    }
    if let Some(v) = voice {
        data[VOCAL] = v;
    }
    Some(Stems { track_id: track.id, frames, data })
}

/// Frames (by centre) whose sound reaches samples `x0..x1`, with enough
/// before for the first of those samples to be whole.
fn centres(p: &Params, x0: usize, x1: usize) -> std::ops::RangeInclusive<isize> {
    let (n, hop) = (p.n as isize, p.hop as isize);
    let first = (x0 as isize - n / 2).div_euclid(hop) - n / hop;
    let last = (x1 as isize + n / 2 + hop - 1).div_euclid(hop);
    first..=last
}

fn median(v: &mut [f32]) -> f32 {
    let mid = v.len() / 2;
    *v.select_nth_unstable_by(mid, |a, b| a.total_cmp(b)).1
}

struct Slice {
    left: Vec<Complex32>,
    right: Vec<Complex32>,
    /// Loudness per bin (both channels).
    mag: Vec<f32>,
}

/// Split samples `x0..x1` into `out`: the kept parts to be made, by number,
/// and their pieces. A `voice` given is taken out of the track first.
#[allow(clippy::too_many_arguments)]
fn split_range(track: &Track, voice: Option<&[i16]>, p: &Params, x0: usize, x1: usize, mut out: Vec<(usize, &mut [i16])>, fwd: Arc<dyn Fft<f32>>, inv: Arc<dyn Fft<f32>>, job: &Job) {
    let (n, hop, bins) = (p.n, p.hop, p.bins);
    let width = (2 * TIME_REACH + 1) as usize;
    let mut ring: Vec<Slice> = (0..width).map(|_| Slice { left: vec![Complex32::default(); bins], right: vec![Complex32::default(); bins], mag: vec![0.0; bins] }).collect();
    let mut buf = vec![Complex32::default(); n];
    let mut scratch = vec![Complex32::default(); fwd.get_inplace_scratch_len().max(inv.get_inplace_scratch_len())];
    // The parts being overlapped: [part][sample][L, R], `n` samples from
    // the current frame's start.
    let mut acc = vec![[0.0f32; 2]; KEPT * n];
    let mut tmp = vec![0.0f32; width.max(2 * FREQ_REACH + 1)];
    let mut masks = vec![[0.0f32; KEPT]; bins];
    let norm = 0.5 / n as f32;
    let view = track.view();
    let sound = |i: isize| {
        let (l, r) = view.frame(i);
        match voice {
            Some(v) if i >= 0 && (i as usize) < v.len() / 2 => (l - from_i16(v[i as usize * 2]), r - from_i16(v[i as usize * 2 + 1])),
            _ => (l, r),
        }
    };
    let range = centres(p, x0, x1);
    let (first, last) = (*range.start(), *range.end());
    for g in first - TIME_REACH..=last + TIME_REACH {
        if g & 63 == 0 && job.cancel.load(Ordering::Relaxed) {
            return;
        }
        // Spectrum of frame g: both channels in one transform.
        let start = g * hop as isize - (n / 2) as isize;
        for (i, z) in buf.iter_mut().enumerate() {
            let (l, r) = sound(start + i as isize);
            *z = Complex32::new(l * p.window[i], r * p.window[i]);
        }
        fwd.process_with_scratch(&mut buf, &mut scratch);
        let slot = &mut ring[g.rem_euclid(width as isize) as usize];
        for k in 0..bins {
            let a = buf[k];
            let b = buf[(n - k) % n].conj();
            let l = (a + b) * 0.5;
            let r = (a - b) * Complex32::new(0.0, -0.5);
            slot.left[k] = l;
            slot.right[k] = r;
            slot.mag[k] = 0.5 * (l.norm() + r.norm());
        }

        let c = g - TIME_REACH;
        if c < first {
            continue;
        }
        let row = |d: isize| (c + d).rem_euclid(width as isize) as usize;
        let mid = &ring[row(0)];
        for (k, m) in masks.iter_mut().enumerate() {
            for (j, d) in (-TIME_REACH..=TIME_REACH).enumerate() {
                tmp[j] = ring[row(d)].mag[k];
            }
            let h = median(&mut tmp[..width]);
            let (lo, hi) = (k.saturating_sub(FREQ_REACH), (k + FREQ_REACH).min(bins - 1));
            tmp[..=hi - lo].copy_from_slice(&mid.mag[lo..=hi]);
            // Low down, what rises over the steady level is a beat (the
            // kick under a held bass note shares its bins).
            let pc = median(&mut tmp[..=hi - lo]).max((mid.mag[k] - h) * p.kick[k]);
            let (h2, p2) = (h * h, pc * pc);
            let harmonic = if h2 + p2 > 1e-20 { h2 / (h2 + p2) } else { 0.5 };
            let percussive = 1.0 - harmonic;
            // In the middle: both channels alike, in phase.
            let (l, r) = (mid.left[k], mid.right[k]);
            let power = l.norm_sqr() + r.norm_sqr();
            let alike = if power > 1e-20 { (2.0 * (l * r.conj()).re / power).max(0.0) } else { 0.0 };
            let centre = alike * alike * alike * alike;
            let bass = harmonic * p.bass[k];
            // With the voice out already, what is left in the middle is not one.
            let vocal = if voice.is_some() { 0.0 } else { (harmonic - bass) * p.voice[k] * centre };
            *m = [vocal, harmonic - bass - vocal, bass, percussive * p.kick[k]];
        }

        // Each kept part back to sound, overlapped into `acc`.
        for &(part, _) in &out {
            for k in 0..bins {
                let w = masks[k][part];
                let (l, r) = (mid.left[k] * w, mid.right[k] * w);
                buf[k] = l + r * Complex32::i();
                if k > 0 && k < n / 2 {
                    buf[n - k] = l.conj() + r.conj() * Complex32::i();
                }
            }
            inv.process_with_scratch(&mut buf, &mut scratch);
            let a = &mut acc[part * n..(part + 1) * n];
            for (i, s) in a.iter_mut().enumerate() {
                let w = p.window[i] * norm;
                s[0] += buf[i].re * w;
                s[1] += buf[i].im * w;
            }
        }

        // The first `hop` samples are done: no later frame reaches them.
        let at = c * hop as isize - (n / 2) as isize;
        for (part, piece) in out.iter_mut() {
            let a = &mut acc[*part * n..(*part + 1) * n];
            for (i, s) in a[..hop].iter().enumerate() {
                let x = at + i as isize;
                if x >= x0 as isize && x < x1 as isize {
                    let j = (x as usize - x0) * 2;
                    piece[j] = to_i16(s[0]);
                    piece[j + 1] = to_i16(s[1]);
                }
            }
            a.copy_within(hop.., 0);
            a[n - hop..].fill([0.0; 2]);
        }
        job.done.fetch_add(1, Ordering::Relaxed);
    }
}

#[inline]
pub(crate) fn to_i16(x: f32) -> i16 {
    (x / SCALE * 32767.0).round().clamp(-32768.0, 32767.0) as i16
}

#[inline]
fn from_i16(x: i16) -> f32 {
    x as f32 * (SCALE / 32767.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 44_100;

    /// Five known sounds, and the track they make together.
    fn parts(secs: f64) -> ([Vec<f32>; STEMS], Track) {
        let n = (secs * SR as f64) as usize;
        let mut p: [Vec<f32>; STEMS] = std::array::from_fn(|_| vec![0.0; n * 2]);
        let mut noise = 0x1234_5678u32;
        let mut rnd = move || {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            noise as f32 / u32::MAX as f32 * 2.0 - 1.0
        };
        let mut hat_prev = 0.0;
        let (mut phase, mut kick_phase) = (0.0f32, 0.0f32);
        for i in 0..n {
            let t = i as f32 / SR as f32;
            let tau = std::f32::consts::TAU;
            // A held voice in the middle: 330 Hz with harmonics and a little vibrato.
            phase += tau * 330.0 * (1.0 + 0.01 * (tau * 5.0 * t).sin()) / SR as f32;
            let v: f32 = (1..6).map(|h| (phase * h as f32).sin() / h as f32).sum::<f32>() * 0.15;
            p[0][i * 2] = v;
            p[0][i * 2 + 1] = v;
            // A chord on the left only.
            let m = [523.25f32, 659.25, 783.99].iter().map(|f| (tau * f * t).sin()).sum::<f32>() * 0.08;
            p[1][i * 2] = m;
            // Bass: 55 Hz, in the middle.
            let b = (tau * 55.0 * t).sin() * 0.3;
            p[2][i * 2] = b;
            p[2][i * 2 + 1] = b;
            // Kick, twice a second: a thump falling from 160 to 45 Hz, with a click.
            let since = t % 0.5;
            if since < 1.0 / SR as f32 {
                kick_phase = 0.0;
            }
            kick_phase += tau * (45.0 + 115.0 * (-since / 0.03).exp()) / SR as f32;
            let click = if since < 0.002 { 0.3 } else { 0.0 };
            let k = (kick_phase.sin() * (-since / 0.06).exp() + click) * 0.6;
            p[3][i * 2] = k;
            p[3][i * 2 + 1] = k;
            // Hats: short bursts of high noise four times a second.
            let since = (t + 0.125) % 0.25;
            let x = rnd();
            let h = (x - hat_prev) * (-since / 0.015).exp() * 0.15;
            hat_prev = x;
            p[4][i * 2] = h;
            p[4][i * 2 + 1] = h;
        }
        let mix: Vec<f32> = (0..n * 2).map(|j| p.iter().map(|s| s[j]).sum()).collect();
        (p, Track::new(SR, mix))
    }

    fn dot(a: &[f32], b: &[f32]) -> f64 {
        a.iter().zip(b).map(|(x, y)| *x as f64 * *y as f64).sum()
    }

    #[test]
    fn the_parts_add_up_to_the_track() {
        let (_, track) = parts(3.0);
        let job = Job::default();
        let stems = separate(&track, 3, &job).unwrap();
        assert_eq!(job.progress(), 1.0);
        let all: Vec<Vec<f32>> = (0..STEMS).map(|k| stems.render(&track, k)).collect();
        let worst = (0..track.as_slice().unwrap().len()).map(|j| (all.iter().map(|s| s[j]).sum::<f32>() - track.as_slice().unwrap()[j]).abs()).fold(0.0, f32::max);
        assert!(worst < 2e-4, "{worst}");
        // All on: the track itself, untouched.
        let src = Source::new(&track, Some(&stems), ALL_ON);
        assert!(src.mix.is_none());
    }

    #[test]
    fn each_sound_lands_in_its_part() {
        let (truth, track) = parts(6.0);
        let stems = separate(&track, 4, &Job::default()).unwrap();
        let skip = SR as usize * 2; // past the start
        let got: Vec<Vec<f32>> = (0..STEMS).map(|k| stems.render(&track, k)[skip..].to_vec()).collect();
        for (j, t) in truth.iter().enumerate() {
            let t = &t[skip..];
            let energy = dot(t, t);
            // How much of sound j each part carries.
            let share: Vec<f64> = got.iter().map(|g| dot(g, t) / energy).collect();
            let best = (0..STEMS).max_by(|&a, &b| share[a].total_cmp(&share[b])).unwrap();
            println!("{}: {:?}", NAMES[j], share.iter().map(|s| (s * 100.0).round()).collect::<Vec<_>>());
            assert_eq!(best, j, "{} went to {}", NAMES[j], NAMES[best]);
            assert!(share[j] > 0.6, "{}: {share:?}", NAMES[j]);
        }
    }

    #[test]
    fn envelopes_follow_the_parts() {
        let bins_of = |t: &Track| waveform::compute(&t.mono(), SR).bins();
        let (_, track) = parts(4.0);
        let stems = separate(&track, 4, &Job::default()).unwrap();
        let env = stems.envelopes(&track);
        assert_eq!(env.len(), STEMS * bins_of(&track));

        let rate = SR as f64 / waveform::hop(SR) as f64;
        let top = |k: usize, from: f64, to: f64| ((from * rate) as usize..(to * rate) as usize).map(|b| env[b * STEMS + k]).max().unwrap();
        let kick = NAMES.iter().position(|n| *n == "kick").unwrap();
        for beat in 2..7 {
            let t = beat as f64 * 0.5;
            // Loud as it falls, gone well before the next one.
            let (hit, gap) = (top(kick, t, t + 0.06), top(kick, t + 0.32, t + 0.45));
            assert!(hit > 90 && gap < hit / 4, "kick at {t}: {hit}, then {gap}");
            // Hats fall at 1/8 s and every quarter after it.
            let (hit, gap) = (top(HIHAT, t + 0.125, t + 0.16), top(HIHAT, t + 0.26, t + 0.35));
            assert!(hit > gap * 2, "hat at {t}: {hit}, then {gap}");
        }
        // The voice is held: there in every bin.
        assert!((100..500).all(|b| env[b * STEMS] > 10));

        // What the kept parts leave is the hi-hat, to a level of 255.
        let hop = waveform::hop(SR);
        let mono = |v: &[f32], i: usize| (v[i * 2] + v[i * 2 + 1]) * 0.5;
        let all: Vec<Vec<f32>> = (0..STEMS).map(|k| stems.render(&track, k)).collect();
        let peak = track.mono().iter().fold(0.0f32, |a, x| a.max(x.abs()));
        for b in [0, 77, 300, env.len() / STEMS - 1] {
            for (k, part) in all.iter().enumerate() {
                let want = (b * hop..((b + 1) * hop).min(track.frames())).map(|i| mono(part, i).abs()).fold(0.0, f32::max) / peak * 255.0;
                assert!((env[b * STEMS + k] as f32 - want).abs() <= 1.0, "bin {b}, {}", NAMES[k]);
            }
        }

        // Silence is silence; one frame past a bin is one more bin.
        for frames in [hop * 40, hop * 40 + 1] {
            let quiet = Track::new(SR, vec![0.0; frames * 2]);
            let env = separate(&quiet, 2, &Job::default()).unwrap().envelopes(&quiet);
            assert_eq!(env.len(), STEMS * bins_of(&quiet));
            assert_eq!(env.len() / STEMS, frames.div_ceil(hop));
            assert!(env.iter().all(|b| *b == 0));
        }
    }

    #[test]
    fn splits_on_any_number_of_threads_alike() {
        let (_, track) = parts(2.0);
        let a = separate(&track, 1, &Job::default()).unwrap();
        let b = separate(&track, 7, &Job::default()).unwrap();
        assert_eq!(a.data, b.data);
    }

    #[test]
    fn a_voice_given_is_the_vocal_and_the_rest_is_split_without_it() {
        let (truth, track) = parts(4.0);
        let voice: Vec<i16> = truth[VOCAL].iter().map(|x| to_i16(*x)).collect();
        // The job counted something else before.
        let job = Job::default();
        job.begin(3);
        job.done.store(3, Ordering::Relaxed);
        let stems = separate_with_vocal(&track, voice.clone(), 3, &job).unwrap();
        assert_eq!(job.progress(), 1.0);
        assert_eq!(job.done.load(Ordering::Relaxed), job.total.load(Ordering::Relaxed));
        assert!(stems.vocal() == voice);
        let got: Vec<Vec<f32>> = (0..STEMS).map(|k| stems.render(&track, k)).collect();
        let mix = track.as_slice().unwrap();
        let worst = (0..mix.len()).map(|j| (got.iter().map(|s| s[j]).sum::<f32>() - mix[j]).abs()).fold(0.0, f32::max);
        assert!(worst < 2e-4, "{worst}");

        let skip = SR as usize * 2;
        for (j, t) in truth.iter().enumerate() {
            let share: Vec<f64> = got.iter().map(|g| dot(&g[skip..], &t[skip..]) / dot(&t[skip..], &t[skip..])).collect();
            assert!((0..STEMS).all(|k| k == j || share[k] < share[j]) && share[j] > 0.6, "{}: {share:?}", NAMES[j]);
            // None of the voice is left for the others.
            assert!(j != VOCAL || share[1..].iter().all(|s| s.abs() < 0.02), "{share:?}");
        }

        for threads in [1, 7] {
            assert!(separate_with_vocal(&track, voice.clone(), threads, &Job::default()).unwrap().data == stems.data, "{threads} threads");
        }
        assert!(separate_with_vocal(&track, voice[2..].to_vec(), 2, &Job::default()).is_none(), "another track's voice");
    }

    #[test]
    fn no_voice_found_means_an_empty_vocal() {
        // The held sound in the middle goes to the melody then, not to a
        // vocal of our own.
        let (truth, track) = parts(4.0);
        let stems = separate_with_vocal(&track, vec![0; track.frames() * 2], 4, &Job::default()).unwrap();
        assert!(stems.render(&track, VOCAL).iter().all(|x| *x == 0.0));
        let skip = SR as usize * 2;
        let t = &truth[VOCAL][skip..];
        let share = dot(&stems.render(&track, 1)[skip..], t) / dot(t, t);
        assert!(share > 0.8, "{share}");
    }

    #[test]
    fn a_cancelled_split_gives_nothing() {
        let (_, track) = parts(2.0);
        let job = Job::default();
        job.cancel.store(true, Ordering::Relaxed);
        assert!(separate(&track, 2, &job).is_none());
    }

    #[test]
    fn parts_of_another_track_are_not_used() {
        let (_, track) = parts(1.0);
        let stems = separate(&track, 2, &Job::default()).unwrap();
        let other = Track::new(SR, track.to_vec());
        let mut g = ALL_ON;
        g[0] = 0.0;
        assert!(Source::new(&other, Some(&stems), g).mix.is_none());
        assert!(Source::new(&track, Some(&stems), g).mix.is_some());
    }
}
