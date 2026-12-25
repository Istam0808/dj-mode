//! The voice out of a track, by two small neural networks (Spleeter, by
//! Deezer), if the user has fetched them: one guesses the voice's spectrum,
//! the other the rest's, and the voice is the share of the track that the
//! first one claims.
//!
//! The networks learned on finished stereo records at 44.1 kHz and see only
//! what is below 11 kHz, in segments of 12 s. What they are given is brought
//! to what they know: the level of a record, both sides about as loud.
//! That goes for their input alone; the voice is cut from the track as it
//! is. Of a track at a higher rate, all above about 20 kHz stays with the
//! rest.
//!
//! The track is read, transformed and turned back a slice at a time: only
//! the voice itself grows with the track. [`crate::stems::separate_with_vocal`]
//! splits what is left.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

use crate::nn::{self, Net, NetError, Pool};
use crate::resample::Resampler;
use crate::stems::{to_i16, Job};
use crate::track::Track;

/// Longer tracks are refused and keep the ordinary stems: while a deck gets
/// its better parts, it holds both sets (see [`takes`]).
pub const MAX_SECS: f64 = 12.0 * 60.0;
/// So many frames are 12 minutes at 48 kHz, and over 1 GB with both sets. A
/// track stays at its own rate on a deck: at 96 kHz it is 6 minutes.
pub const MAX_FRAMES: usize = 12 * 60 * 48_000;

/// The rate the networks learned at.
const RATE: u32 = 44_100;
const N: usize = 4096;
const HOP: usize = 1024;
const BINS: usize = N / 2 + 1;
/// The networks see the bins below this one (11 kHz).
const LOW: usize = 1024;
/// Above it the voice's share is the mean over this many bins below: with
/// none at all, its "s" sounds would stay behind when it is muted.
const TOP: usize = 256;
/// Slices in one segment, the networks' own length (11.9 s).
const SEG: usize = 512;
/// Slices shared by neighbouring segments, which fade into each other there.
const OVERLAP: usize = 64;
const STEP: usize = SEG - OVERLAP;
/// One channel of a segment, and both.
const SIDE: usize = SEG * LOW;
const NUMBERS: usize = 2 * SIDE;

/// A segment with nothing louder than this in its spectrum (about -86 dB) is
/// silence: not worth running.
const SILENT: f32 = 0.05;
/// The level (RMS) segments are brought to, about that of a finished record:
/// in quieter sound the networks lose the voice.
const LEVEL: f32 = 0.16;
/// Levelling goes this far and no further (18 dB).
const MAX_GAIN: f32 = 8.0;
/// The quieter side is raised until it is this close to the louder one
/// (3 dB): the further apart, the less voice the networks hear.
const NEAR: f32 = 1.412_537_6;
/// A side this far below (30 dB) has nothing of its own worth raising: the
/// networks get the other one twice.
const FAR: f32 = 31.622_776;
/// Samples beyond this (24 dB over full scale) are damage, as those that are
/// no numbers.
const LOUDEST: f32 = 16.0;

/// Whether a track of so many frames is short enough.
pub fn takes(frames: usize, rate: u32) -> bool {
    frames <= MAX_FRAMES && frames as f64 <= MAX_SECS * rate as f64
}

pub struct Separator {
    vocals: Net,
    rest: Net,
    pool: Pool,
}

impl Separator {
    /// Both files are read whole; they may have any name.
    pub fn open(vocals: &Path, accompaniment: &Path, threads: usize) -> Result<Separator, NetError> {
        Ok(Separator { vocals: Net::open(vocals, "x", "y")?, rest: Net::open(accompaniment, "x", "y")?, pool: nn::pool(threads) })
    }

    /// The voice, interleaved, `track.frames() * 2` samples at the stems'
    /// scale. `None`: cancelled. The track must be decoded to its end.
    pub fn vocal(&self, track: &Track, job: &Job) -> Result<Option<Vec<i16>>, NetError> {
        vocal_with(track, job, &mut |x| {
            let shape = [2, 1, SEG, LOW];
            let v = self.vocals.run(&self.pool, shape, x.clone(), NUMBERS)?;
            Ok((v, self.rest.run(&self.pool, shape, x, NUMBERS)?))
        })
    }
}

/// [`Separator::vocal`] with `run` for the networks: a segment's magnitudes
/// in (channels, slices, bins), the voice's and the rest's out.
#[allow(clippy::type_complexity)]
fn vocal_with(track: &Track, job: &Job, run: &mut dyn FnMut(Vec<f32>) -> Result<(Vec<f32>, Vec<f32>), NetError>) -> Result<Option<Vec<i16>>, NetError> {
    if !takes(track.frames(), track.sample_rate) {
        return Err(NetError::Run(format!("{:.0} s at {} Hz are too much", track.duration(), track.sample_rate)));
    }
    let mut reader = Reader::new(track);
    let mut writer = Writer::new(track);
    let total = slices(reader.samples());
    let segments = if total == 0 { 0 } else { total.saturating_sub(SEG).div_ceil(STEP) + 1 };
    job.begin(segments);

    let mut held: Vec<Slice> = Vec::with_capacity(SEG.min(total));
    let mut row = [vec![0.0f32; BINS], vec![0.0f32; BINS]];
    // The segment before: its mask and first slice.
    let (mut old, mut old_first) = (Vec::new(), 0);
    let mut next = 0; // the first slice not written yet
    for s in 0..segments {
        if job.cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        // The last one ends with the track: over silence put after it the
        // networks do worse.
        let last = s + 1 == segments;
        let first = if last { total.saturating_sub(SEG) } else { s * STEP };
        let gone = (first - old_first).min(held.len());
        held.rotate_left(gone);
        for k in held.len() - gone..SEG.min(total - first) {
            if k == held.len() {
                held.push(Slice::default());
            }
            reader.slice(&mut held[k]);
        }

        let mask = match input(&held) {
            None => Vec::new(), // none of it is voice
            Some(x) => {
                let (mut v, a) = run(x)?;
                v.iter_mut().zip(&a).for_each(|(v, a)| {
                    let (v2, a2) = (*v * *v, a * a);
                    *v = (v2 + 5e-11) / (v2 + a2 + 1e-10);
                });
                v
            }
        };

        // Its last slices wait for the next segment: the fade needs both.
        let until = if last { total } else { first + STEP };
        for t in next..until {
            let w = if s == 0 || t >= next + OVERLAP { 1.0 } else { (t - next + 1) as f32 / (OVERLAP + 1) as f32 };
            for (c, out) in row.iter_mut().enumerate() {
                out.fill(0.0);
                let mut add = |m: &[f32], k: usize, w: f32| {
                    if !m.is_empty() {
                        out.iter_mut().zip(&m[(c * SEG + k) * LOW..][..LOW]).for_each(|(o, m)| *o += m * w);
                    }
                };
                add(&mask, t - first, w);
                if w < 1.0 {
                    add(&old, t - old_first, 1.0 - w);
                }
                let mean = out[LOW - TOP..LOW].iter().sum::<f32>() / TOP as f32;
                out[LOW..].fill(mean);
            }
            writer.slice(&held[t - first], &row);
        }
        next = until;
        (old, old_first) = (mask, first);
        job.done.fetch_add(1, Ordering::Relaxed);
    }
    Ok(Some(writer.finish()))
}

/// Slices a track of so many samples at [`RATE`] takes: every sample is in
/// four of them.
fn slices(samples: usize) -> usize {
    if samples == 0 {
        0
    } else {
        (samples - 1) / HOP + N / HOP
    }
}

/// What the networks get of a segment; `None` if it is silence.
fn input(held: &[Slice]) -> Option<Vec<f32>> {
    let mut x = vec![0.0f32; NUMBERS];
    for (k, slice) in held.iter().enumerate() {
        for (c, ch) in [&slice.left, &slice.right].into_iter().enumerate() {
            let at = (c * SEG + k) * LOW;
            x[at..at + LOW].iter_mut().zip(ch).for_each(|(m, z)| *m = z.norm());
        }
    }
    // By the sound as it is, before any gain.
    if x.iter().all(|m| *m < SILENT) {
        return None;
    }
    let (l, r) = (power(&x[..SIDE]).sqrt(), power(&x[SIDE..]).sqrt());
    let (loud, quiet) = if l > r { (0, SIDE) } else { (SIDE, 0) };
    let apart = (l.max(r) / l.min(r).max(1e-9)) as f32;
    if apart > FAR {
        x.copy_within(loud..loud + SIDE, quiet);
    } else if apart > NEAR {
        x[quiet..quiet + SIDE].iter_mut().for_each(|m| *m *= apart / NEAR);
    }
    // Each segment by itself: a quiet verse of a loud track would stay
    // quiet under one gain for all of it.
    let gain = (LEVEL / loudness(&x, held.len())).clamp(1.0 / MAX_GAIN, MAX_GAIN);
    x.iter_mut().for_each(|m| *m *= gain);
    Some(x)
}

fn power(x: &[f32]) -> f64 {
    x.iter().map(|m| (m * m) as f64).sum()
}

/// RMS of the sound behind a segment's magnitudes where it plays: slices
/// 20 dB below its loudest one are left out.
fn loudness(x: &[f32], slices: usize) -> f32 {
    let side = |c: usize, k: usize| power(&x[(c * SEG + k) * LOW..][..LOW]);
    let powers: Vec<f64> = (0..slices).map(|k| side(0, k) + side(1, k)).collect();
    let top = powers.iter().fold(0.0, |a: f64, p| a.max(*p));
    let (sum, n) = powers.iter().filter(|p| **p >= top * 0.01).fold((0.0, 0), |(s, n), p| (s + p, n + 1));
    // Two sides, half a spectrum each; the window's square is 0.375 on
    // average.
    ((sum / n.max(1) as f64 / 0.375).sqrt() / N as f64) as f32
}

/// Periodic Hann, before the transform and after it: the four windows over
/// a sample add up to 1.5.
fn hann() -> Vec<f32> {
    (0..N).map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos()).collect()
}

/// Both channels' spectra over [`N`] samples.
struct Slice {
    left: Vec<Complex32>,
    right: Vec<Complex32>,
}

impl Default for Slice {
    fn default() -> Slice {
        Slice { left: vec![Complex32::default(); BINS], right: vec![Complex32::default(); BINS] }
    }
}

/// Reads the track at [`RATE`] and transforms it, a slice at a time.
struct Reader<'a> {
    track: &'a Track,
    at: usize,
    resampler: Option<Resampler>,
    /// At [`RATE`], not used yet.
    ready: Vec<f32>,
    /// The last [`N`] samples, interleaved.
    last: Vec<f32>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl<'a> Reader<'a> {
    fn new(track: &'a Track) -> Reader<'a> {
        let fft = FftPlanner::new().plan_fft_forward(N);
        Reader {
            track,
            at: 0,
            resampler: (track.sample_rate != RATE).then(|| Resampler::new(track.sample_rate, RATE)),
            ready: Vec::new(),
            last: vec![0.0; N * 2],
            window: hann(),
            buf: vec![Complex32::default(); N],
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
        }
    }

    /// The track's length at [`RATE`].
    fn samples(&self) -> usize {
        (self.track.frames() as u64 * RATE as u64).div_ceil(self.track.sample_rate as u64) as usize
    }

    /// Puts the next [`HOP`] samples at the end of `last`, silence after the
    /// track's end.
    fn advance(&mut self) {
        let frames = self.track.frames();
        while self.ready.len() < HOP * 2 && self.at < frames {
            let end = (self.at + N).min(frames);
            let mut piece = self.track.copy(self.at, end);
            // One bad sample would spoil the whole segment.
            piece.iter_mut().for_each(|s| *s = if s.is_finite() { s.clamp(-LOUDEST, LOUDEST) } else { 0.0 });
            self.at = end;
            match &mut self.resampler {
                None => self.ready.append(&mut piece),
                Some(r) => {
                    r.process(&piece, &mut self.ready);
                    if end == frames {
                        r.flush(&mut self.ready);
                    }
                }
            }
        }
        let n = self.ready.len().min(HOP * 2);
        self.last.copy_within(HOP * 2.., 0);
        let new = &mut self.last[(N - HOP) * 2..];
        new[..n].copy_from_slice(&self.ready[..n]);
        new[n..].fill(0.0);
        self.ready.drain(..n);
    }

    fn slice(&mut self, out: &mut Slice) {
        self.advance();
        for ((z, s), w) in self.buf.iter_mut().zip(self.last.chunks_exact(2)).zip(&self.window) {
            *z = Complex32::new(s[0] * w, s[1] * w);
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        // Both channels came in one transform.
        for k in 0..BINS {
            let a = self.buf[k];
            let b = self.buf[(N - k) % N].conj();
            out.left[k] = (a + b) * 0.5;
            out.right[k] = (a - b) * Complex32::new(0.0, -0.5);
        }
    }
}

/// Turns masked slices back into sound at the track's rate.
struct Writer {
    out: Vec<i16>,
    /// The track's length, both channels.
    len: usize,
    /// Slices to come that end before the track begins.
    early: usize,
    resampler: Option<Resampler>,
    piece: Vec<f32>,
    /// The slices overlapped so far, interleaved, [`N`] samples.
    acc: Vec<f32>,
    window: Vec<f32>,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
}

impl Writer {
    fn new(track: &Track) -> Writer {
        let fft = FftPlanner::new().plan_fft_inverse(N);
        let len = track.frames() * 2;
        Writer {
            out: Vec::with_capacity(len),
            len,
            early: N / HOP - 1,
            resampler: (track.sample_rate != RATE).then(|| Resampler::new(RATE, track.sample_rate)),
            piece: Vec::new(),
            acc: vec![0.0; N * 2],
            window: hann().iter().map(|w| w / 1.5 / N as f32).collect(),
            buf: vec![Complex32::default(); N],
            scratch: vec![Complex32::default(); fft.get_inplace_scratch_len()],
            fft,
        }
    }

    /// Adds a slice under `mask` (left, right).
    fn slice(&mut self, slice: &Slice, mask: &[Vec<f32>; 2]) {
        for k in 0..BINS {
            let (l, r) = (slice.left[k] * mask[0][k], slice.right[k] * mask[1][k]);
            self.buf[k] = l + r * Complex32::i();
            if k > 0 && k < N / 2 {
                self.buf[N - k] = l.conj() + r.conj() * Complex32::i();
            }
        }
        self.fft.process_with_scratch(&mut self.buf, &mut self.scratch);
        for ((s, z), w) in self.acc.chunks_exact_mut(2).zip(&self.buf).zip(&self.window) {
            s[0] += z.re * w;
            s[1] += z.im * w;
        }
        // The first samples are done: no later slice reaches them.
        if self.early > 0 {
            self.early -= 1;
        } else {
            match &mut self.resampler {
                None => self.piece.extend_from_slice(&self.acc[..HOP * 2]),
                Some(r) => r.process(&self.acc[..HOP * 2], &mut self.piece),
            }
            self.put();
        }
        self.acc.copy_within(HOP * 2.., 0);
        self.acc[(N - HOP) * 2..].fill(0.0);
    }

    /// `piece` to the voice, as much as the track is long.
    fn put(&mut self) {
        let left = self.len - self.out.len();
        self.out.extend(self.piece.drain(..).take(left).map(to_i16));
    }

    fn finish(mut self) -> Vec<i16> {
        if let Some(r) = &mut self.resampler {
            r.flush(&mut self.piece);
        }
        self.put();
        self.out.resize(self.len, 0);
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stems::SCALE;

    type Nets = Result<(Vec<f32>, Vec<f32>), NetError>;

    /// All of it is voice.
    fn all(x: Vec<f32>) -> Nets {
        let rest = vec![0.0; x.len()];
        Ok((x, rest))
    }

    fn noise(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 17;
                s ^= s << 5;
                (s as f32 / u32::MAX as f32 - 0.5) * 0.8
            })
            .collect()
    }

    /// Tones up to 15 kHz: nothing a resampler would cut. A little noise
    /// under them, as in any record: where there is nothing at all the mask
    /// is 0.5, and the bins above 11 kHz go by the mean.
    fn soft(rate: u32, frames: usize) -> Vec<f32> {
        let tones = [97.0, 440.0, 1310.0, 3777.0, 9001.0, 15000.0f64];
        let at = |i: usize, p: f64| tones.iter().map(|hz| (std::f64::consts::TAU * (hz * i as f64 / rate as f64 + p * hz)).sin() as f32 * 0.12).sum::<f32>();
        let mut hiss = noise(frames * 2, 9).into_iter().map(|n| n * 2e-4);
        let mut some = move || hiss.next().unwrap();
        (0..frames).flat_map(|i| [at(i, 0.0013) + some(), at(i, 0.0171) + some()]).collect()
    }

    fn worst(got: &[i16], want: &[f32]) -> f32 {
        got.iter().zip(want).map(|(g, w)| (*g as f32 * SCALE / 32767.0 - w).abs()).fold(0.0, f32::max)
    }

    fn rms(x: &[f32]) -> f32 {
        (power(x) / x.len() as f64).sqrt() as f32
    }

    #[test]
    fn all_voice_gives_the_track_back() {
        // Every length around the seams of segments: a slice left out or
        // written twice would show.
        let whole = |slices: usize| (slices - 3) * HOP;
        let at_44 = [1, HOP, HOP + 1, whole(SEG), whole(SEG) + 1, whole(SEG + STEP), whole(SEG + STEP) + 1, 900_000];
        for (rate, frames) in at_44.map(|n| (44_100, n)).into_iter().chain([(48_000, 700_001), (96_000, 300_000), (22_050, 300_000)]) {
            let x = soft(rate, frames);
            let track = Track::new(rate, x.clone());
            let job = Job::default();
            let mut runs = 0;
            let y = vocal_with(&track, &job, &mut |x| {
                runs += 1;
                assert_eq!(x.len(), NUMBERS);
                all(x)
            })
            .unwrap()
            .unwrap();
            assert_eq!((y.len(), job.progress()), (x.len(), 1.0));
            // The resampler's own cut at the ends of the track aside.
            let edge = if rate == RATE { 0 } else { 256 };
            let w = worst(&y[edge..y.len() - edge], &x[edge..x.len() - edge]);
            println!("{rate} {frames}: {runs} runs, worst {w:.6}");
            assert!(w < 1e-3, "{rate}, {frames}: {w}");
        }
    }

    #[test]
    fn a_split_by_frequency_is_clean_at_the_seams() {
        // 300 Hz to the voice, 3 kHz to the rest, over four segments.
        let frames = 44_100 * 40;
        let tone = |hz: f64, i: usize| ((hz * i as f64 / 44_100.0).fract() * std::f64::consts::TAU).sin() as f32 * 0.3;
        let x: Vec<f32> = (0..frames).flat_map(|i| [tone(300.0, i) + tone(3000.0, i); 2]).collect();
        let mut runs = 0;
        let y = vocal_with(&Track::new(44_100, x), &Job::default(), &mut |x| {
            runs += 1;
            let part = |low: bool| x.iter().enumerate().map(|(i, m)| if (i % LOW < 100) == low { *m } else { 0.0 }).collect();
            Ok((part(true), part(false)))
        })
        .unwrap()
        .unwrap();
        assert_eq!(runs, 4);
        let want: Vec<f32> = (0..frames).flat_map(|i| [tone(300.0, i); 2]).collect();
        let inside = 8192..want.len() - 8192;
        let w = worst(&y[inside.clone()], &want[inside]);
        assert!(w < 0.3 * 0.01, "{w}");
    }

    #[test]
    fn segments_fade_into_each_other() {
        // The networks change their mind from one segment to the next: all
        // of it is voice, then nothing.
        let frames = 44_100 * 20;
        let x: Vec<f32> = noise(frames * 2, 5);
        let mut runs = 0;
        let y = vocal_with(&Track::new(44_100, x.clone()), &Job::default(), &mut |x| {
            runs += 1;
            let zero = vec![0.0; x.len()];
            Ok(if runs == 1 { (x, zero) } else { (zero, x) })
        })
        .unwrap()
        .unwrap();
        assert_eq!(runs, 2);
        // The share of the track over each slice's hop.
        let share: Vec<f32> = y.chunks(HOP * 2).zip(x.chunks(HOP * 2)).map(|(y, x)| y.iter().zip(x).map(|(y, x)| *y as f32 * SCALE / 32767.0 * x).sum::<f32>() / x.iter().map(|x| x * x).sum::<f32>()).collect();
        let step = share.windows(2).map(|w| (w[0] - w[1]).abs()).fold(0.0, f32::max);
        assert!(step < 0.05, "{step}");
        assert!((share[STEP - 8] - 1.0).abs() < 1e-3 && share[SEG + 4].abs() < 1e-3);
    }

    #[test]
    fn the_last_segment_ends_with_the_track() {
        // Loud at the very end only.
        let n = 44_100 * 2 * 20;
        let x: Vec<f32> = noise(n, 5).iter().enumerate().map(|(i, s)| if i < n - N * 4 { s * 0.05 } else { *s }).collect();
        let mut ends = Vec::new();
        vocal_with(&Track::new(44_100, x), &Job::default(), &mut |x| {
            let at = |k: usize| rms(&x[k * LOW..(k + 1) * LOW]);
            ends.push(at(SEG - 6) / at(SEG - 40));
            all(x)
        })
        .unwrap();
        assert!(ends.len() == 2 && ends[0] < 2.0 && ends[1] > 10.0, "{ends:?}");
    }

    #[test]
    fn silence_never_runs_the_networks_and_cancel_gives_nothing() {
        let never = &mut |_: Vec<f32>| -> Nets { panic!("ran") };
        let quiet = vocal_with(&Track::new(44_100, vec![0.0; 44_100 * 2 * 15]), &Job::default(), never).unwrap().unwrap();
        assert!(quiet.iter().all(|s| *s == 0) && quiet.len() == 44_100 * 2 * 15);
        // Silence is what the track holds, not what levelling makes of it.
        let hiss: Vec<f32> = noise(44_100 * 2 * 3, 7).iter().map(|s| s * 2e-5).collect();
        assert!(vocal_with(&Track::new(44_100, hiss), &Job::default(), never).unwrap().unwrap().iter().all(|s| *s == 0));
        assert!(vocal_with(&Track::new(44_100, vec![]), &Job::default(), never).unwrap().unwrap().is_empty());

        // Given up at the start, and half way.
        let track = Track::new(44_100, noise(44_100 * 2 * 40, 3));
        for after in [0, 2] {
            let job = Job::default();
            job.cancel.store(after == 0, Ordering::Relaxed);
            let mut runs = 0;
            let got = vocal_with(&track, &job, &mut |x| {
                runs += 1;
                job.cancel.store(runs == after, Ordering::Relaxed);
                all(x)
            });
            assert!(got.unwrap().is_none() && runs == after);
        }
        // And what goes wrong in the networks is told.
        assert!(matches!(vocal_with(&track, &Job::default(), &mut |_| Err(NetError::Run("no".into()))), Err(NetError::Run(e)) if e == "no"));
    }

    #[test]
    fn a_track_over_the_limit_is_refused() {
        let long = |secs: usize| Track::new(1000, vec![0.0; secs * 1000 * 2]);
        let mut never = |_| panic!("ran");
        assert!(matches!(vocal_with(&long(MAX_SECS as usize + 1), &Job::default(), &mut never), Err(NetError::Run(_))));
        assert!(vocal_with(&long(MAX_SECS as usize), &Job::default(), &mut never).unwrap().is_some());
    }

    #[test]
    fn the_limit_is_of_memory_as_well() {
        let secs = |s: usize, rate: u32| takes(s * rate as usize, rate);
        // Up to 48 kHz it is the time that counts, above it the frames.
        for rate in [8000, 44_100, 48_000] {
            assert!(secs(720, rate) && !secs(721, rate), "{rate}");
        }
        assert!(secs(360, 96_000) && !secs(361, 96_000) && secs(180, 192_000) && !secs(181, 192_000));
        assert!(!takes(MAX_FRAMES + 1, 48_000) && takes(0, 44_100));
        // (Zeros nobody reads take no memory: it is refused before.)
        let heavy = Track::new(192_000, vec![0.0; (MAX_FRAMES + 1) * 2]);
        assert!(matches!(vocal_with(&heavy, &Job::default(), &mut |_| panic!("ran")), Err(NetError::Run(_))));
    }

    /// The levels (RMS of the magnitudes, left and right) every segment of
    /// `x` is given to the networks at, and the voice when all of it is.
    fn given(x: &[f32]) -> (Vec<[f32; 2]>, Vec<i16>) {
        let mut levels = Vec::new();
        let y = vocal_with(&Track::new(44_100, x.to_vec()), &Job::default(), &mut |x| {
            assert!(x.iter().all(|m| m.is_finite()));
            levels.push([rms(&x[..SIDE]), rms(&x[SIDE..])]);
            all(x)
        });
        (levels, y.unwrap().unwrap())
    }

    fn db(a: f32, b: f32) -> f32 {
        20.0 * (a / b).log10()
    }

    #[test]
    fn the_sides_are_held_near_each_other_for_the_networks_alone() {
        let x = noise(44_100 * 2 * 10, 11);
        // By how much the left is over the right, and what the networks get.
        for (over, want) in [(0.0f32, 0.0), (2.0, 2.0), (-2.0, -2.0), (6.0, 3.0), (-12.0, -3.0), (20.0, 3.0), (29.0, 3.0), (-31.0, 0.0), (45.0, 0.0), (200.0, 0.0)] {
            let gain = |on: bool| if on { 10f32.powf(-over.abs() / 20.0) } else { 1.0 };
            let x: Vec<f32> = x.chunks_exact(2).flat_map(|f| [f[0] * gain(over < 0.0), f[1] * gain(over > 0.0)]).collect();
            let (levels, y) = given(&x);
            let got = db(levels[0][0], levels[0][1]);
            assert!((got - want).abs() < 0.2, "{over} dB apart: given {got}");
            // The voice keeps the sides as they were.
            let w = worst(&y, &x);
            assert!(w < 2e-3, "{over} dB apart: {w}");
        }
    }

    #[test]
    fn each_segment_is_levelled_by_itself() {
        // Three segments: a quiet verse, then the track as loud as records
        // are.
        let x = |quiet: f32, loud: f32| -> Vec<f32> {
            let n = 44_100 * 2;
            noise(n * 32, 13).iter().enumerate().map(|(i, s)| s / 0.231 * if i < n * 12 { quiet } else { loud }).collect()
        };
        let (even, _) = given(&x(0.16, 0.16));
        assert_eq!(even.len(), 3);
        for (quiet, loud) in [(0.032, 0.16), (0.03, 0.5)] {
            let (levels, y) = given(&x(quiet, loud));
            for (s, (a, b)) in levels.iter().zip(&even).enumerate().filter(|(s, _)| *s != 1) {
                assert!(db(a[0], b[0]).abs() < 0.5, "segment {s} of {quiet} and {loud}: {} dB off", db(a[0], b[0]));
            }
            assert!(worst(&y, &x(quiet, loud)) < 2e-3);
        }
        // 18 dB and no more. (Of white noise the networks see half the power.)
        let (levels, _) = given(&x(0.002, 0.16));
        let off = db(levels[0][0], even[0][0]);
        assert!((off - db(0.002 * MAX_GAIN * 0.5f32.sqrt(), LEVEL)).abs() < 0.5, "{off}");
    }

    #[test]
    fn a_bad_sample_costs_no_more_than_itself() {
        let clean = soft(44_100, 44_100 * 8);
        let (want, _) = given(&clean);
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e38, -1e38] {
            let mut x = clean.clone();
            x[400_001] = bad;
            let (levels, y) = given(&x);
            assert!(db(levels[0][1], want[0][1]).abs() < 6.0, "{bad} changed the level");
            // All around it the voice is there as before.
            let around = 400_001 - N * 2..400_001 + N * 2;
            assert!(worst(&y[..around.start], &clean) < 1e-3, "{bad}");
            assert!(worst(&y[around.end..], &clean[around.end..]) < 1e-3, "{bad}");
        }
    }

    // ------------------------------------------- with the real networks --
    // By hand, with the folder of the two files in DJ_MODELS:
    // cargo test -p dj-engine --lib -- --ignored --nocapture real_vocal

    fn real(threads: usize) -> Separator {
        let dir = std::path::PathBuf::from(std::env::var("DJ_MODELS").expect("DJ_MODELS: the folder of vocals.onnx and accompaniment.onnx"));
        Separator::open(&dir.join("vocals.onnx"), &dir.join("accompaniment.onnx"), threads).unwrap()
    }

    /// DJ_TRACK: the voice and the rest of it as WAVs, for a person to hear,
    /// and what they cost.
    #[test]
    #[ignore = "needs the model's files and a track"]
    fn real_vocal() {
        use crate::encode::{create, Format};
        use crate::stems::{separate_with_vocal, STEMS, VOCAL};
        use std::time::Instant;
        let path = std::path::PathBuf::from(std::env::var("DJ_TRACK").expect("DJ_TRACK: a track"));
        let track = crate::decode::decode_file(&path).unwrap();
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);
        // Memory in use now and then, as the system sees it.
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let watch = std::thread::spawn({
            let done = done.clone();
            move || {
                let mut most = 0;
                while !done.load(Ordering::Relaxed) {
                    let ps = std::process::Command::new("ps").args(["-o", "rss=", "-p", &std::process::id().to_string()]).output();
                    most = most.max(ps.ok().and_then(|o| String::from_utf8_lossy(&o.stdout).trim().parse::<u64>().ok()).unwrap_or(0));
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                most / 1024
            }
        });
        let at = Instant::now();
        let sep = real(threads);
        let open = at.elapsed().as_secs_f64();
        let voice = sep.vocal(&track, &Job::default()).unwrap().unwrap();
        let net = at.elapsed().as_secs_f64() - open;
        drop(sep);
        done.store(true, Ordering::Relaxed);
        let most = watch.join().unwrap();
        let at = Instant::now();
        let stems = separate_with_vocal(&track, voice, threads, &Job::default()).unwrap();
        let split = at.elapsed().as_secs_f64();
        println!("{:.0} s of music on {threads} threads: opened in {open:.1} s, voice in {net:.1} s ({:.0} times as fast as it plays), split in {split:.1} s", track.duration(), track.duration() / net);
        println!("most memory: {most} MB, {} MB of it the track", track.resident_bytes() >> 20);

        let dir = std::env::temp_dir().join("djmode-real-vocal");
        std::fs::create_dir_all(&dir).unwrap();
        let name = path.file_stem().unwrap().to_string_lossy();
        let voice = stems.render(&track, VOCAL);
        let mix = track.to_vec();
        let rest: Vec<f32> = mix.iter().zip(&voice).map(|(m, v)| m - v).collect();
        let all: Vec<Vec<f32>> = (0..STEMS).map(|k| stems.render(&track, k)).collect();
        let off = (0..mix.len()).map(|i| (all.iter().map(|p| p[i]).sum::<f32>() - mix[i]).abs()).fold(0.0, f32::max);
        assert!(off < 2e-4, "the parts do not add up: {off}");
        for (what, x) in [("voice", &voice), ("rest", &rest)] {
            let file = dir.join(format!("{name} - {what}.wav"));
            let mut w = create(&file, Format::Wav, 16, track.sample_rate).unwrap();
            w.write(x).unwrap();
            w.finish().unwrap();
            println!("{what}: {:.1} dB RMS, {}", 20.0 * rms(x).log10(), file.display());
        }
    }

    /// Whether the decks keep playing: how long blocks of 128 frames take
    /// on their own, while the networks run and while the rest is split.
    #[test]
    #[ignore = "needs the model's files; a measurement"]
    fn real_playing_beside_the_networks() {
        use crate::command::{Command, DeckCmd};
        use crate::stems::{separate, separate_with_vocal};
        use std::time::{Duration, Instant};
        const FRAMES: usize = 128;
        let block = Duration::from_secs_f64(FRAMES as f64 / 48_000.0);
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 4);

        let (mut tx, rx) = rtrb::RingBuffer::new(64);
        let (gtx, _garbage) = rtrb::RingBuffer::new(64);
        let mut core = crate::core::Core::new(rx, gtx, Default::default());
        core.set_format(48_000.0, 2);
        for deck in 0..2 {
            let t = Arc::new(Track::new(48_000, soft(48_000, 48_000 * 240)));
            let parts = Arc::new(separate(&t, threads, &Job::default()).unwrap());
            for c in [DeckCmd::Load(t), DeckCmd::SetStems(parts), DeckCmd::SetStemGains([0.0, 1.0, 1.0, 1.0, 1.0]), DeckCmd::SetKeyLock(true), DeckCmd::SetTempo(0.06), DeckCmd::Play] {
                tx.push(Command::Deck(deck, c)).ok().unwrap();
            }
        }

        // 0: nothing beside, 1: the networks, 2: the split, 3: the end.
        let stage = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let work = std::thread::spawn({
            let stage = stage.clone();
            move || {
                let sep = real(threads);
                let track = Track::new(44_100, soft(44_100, 44_100 * 240));
                std::thread::sleep(Duration::from_secs(3));
                stage.store(1, Ordering::Relaxed);
                let voice = sep.vocal(&track, &Job::default()).unwrap().unwrap();
                stage.store(2, Ordering::Relaxed);
                separate_with_vocal(&track, voice, threads, &Job::default()).unwrap();
                stage.store(3, Ordering::Relaxed);
            }
        });
        let render = std::thread::spawn(move || {
            as_the_audio_thread(block);
            // How long each block took, and how late after its start it was
            // ready.
            let mut took: [Vec<(f64, f64)>; 3] = Default::default();
            let mut out = vec![0.0f32; FRAMES * 2];
            let mut heard = 0.0f32;
            let from = Instant::now();
            for n in 1u32.. {
                let due = from + block * n;
                std::thread::sleep(due.saturating_duration_since(Instant::now()));
                let at = Instant::now();
                core.process(&mut out);
                let end = Instant::now();
                heard = out.iter().fold(heard, |a, s| a.max(s.abs()));
                let Some(list) = took.get_mut(stage.load(Ordering::Relaxed)) else { break };
                list.push(((end - at).as_secs_f64(), (end - due).as_secs_f64()));
            }
            assert!(heard > 0.1, "nothing played");
            took
        });
        let took = render.join().unwrap();
        work.join().unwrap();
        let budget = block.as_secs_f64() * 1e3;
        println!("blocks of {FRAMES} frames, {budget:.2} ms each; two decks with key lock and the voice off; {threads} threads beside");
        for (what, list) in ["alone", "beside the networks", "beside the split"].iter().zip(&took) {
            let col = |f: &dyn Fn(&(f64, f64)) -> f64| {
                let mut v: Vec<f64> = list.iter().map(|t| f(t) * 1e3).collect();
                v.sort_by(f64::total_cmp);
                (v[v.len() / 2], v[v.len() * 999 / 1000], v[v.len() - 1], v.iter().filter(|t| **t > budget).count())
            };
            let (a, b) = (col(&|t| t.0), col(&|t| t.1));
            println!("{what:<20} {:>5} blocks; took {:.3} ms as a rule, {:.3} in the worst of 1000, {:.3} at worst; ready after {:.3} / {:.3} / {:.3} ms; {} late", list.len(), a.0, a.1, a.2, b.0, b.1, b.2, b.3);
        }
    }

    /// Puts this thread under the system's real-time scheduling, as
    /// CoreAudio's own is. (Elsewhere it stays an ordinary one, and the
    /// figures come out worse than in the app.)
    fn as_the_audio_thread(block: std::time::Duration) {
        #[cfg(target_os = "macos")]
        {
            extern "C" {
                fn mach_thread_self() -> u32;
                fn mach_timebase_info(info: *mut [u32; 2]) -> i32;
                fn thread_policy_set(thread: u32, flavor: u32, policy: *const u32, count: u32) -> i32;
            }
            let mut base = [0u32; 2];
            // SAFETY: plain calls of the system's own; the pointers are to
            // locals of the sizes it asks for.
            let ok = unsafe {
                mach_timebase_info(&mut base);
                let ticks = |share: f64| (block.as_nanos() as f64 * share * base[1] as f64 / base[0] as f64) as u32;
                // Period, computation, constraint, preemptible.
                let policy = [ticks(1.0), ticks(0.5), ticks(1.0), 1];
                const TIME_CONSTRAINT: u32 = 2;
                thread_policy_set(mach_thread_self(), TIME_CONSTRAINT, policy.as_ptr(), 4)
            };
            assert_eq!(ok, 0, "no real-time scheduling");
        }
        #[cfg(not(target_os = "macos"))]
        let _ = block;
    }
}
