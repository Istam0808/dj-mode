//! Announcements: a phrase said over the music, in the hall or in the
//! headphones only. The music makes way for it: quieter, or without its
//! voice where the track is split into stems.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::dsp::{hermite, Limiter};
use crate::status::Shared;
use crate::track::Track;

/// What the music does while an announcement is heard in the hall.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Over {
    /// Quieter.
    #[default]
    Duck,
    /// Without its voice (quieter where a track is not split into stems).
    Voice,
    /// As it is.
    None,
}

pub enum AnnounceCmd {
    /// Say it, instead of what is being said now. `duck`: linear gain of
    /// the music (0…1). `volume`: 0…1, heard as v².
    Play { sample: Arc<Track>, phones: bool, over: Over, duck: f32, volume: f32 },
    Volume(f32),
    Stop,
}

/// The music goes down (from full to nothing) and comes back in so long.
const DOWN_SECS: f64 = 0.15;
const UP_SECS: f64 = 0.4;
/// A phrase cut short fades out.
const FADE_SECS: f64 = 0.01;

/// A phrase being said.
struct Speech {
    sample: Arc<Track>,
    /// Frames of the sample.
    pos: f64,
    gain: f32,
    phones: bool,
    over: Over,
    duck: f32,
}

impl Speech {
    /// Add it into `out`, `leaving`: fading out. False once it is over.
    fn render(&mut self, out: &mut [f32], sr: f64, (v0, v1): (f32, f32), leaving: bool) -> bool {
        let end = self.sample.frames() as f64;
        let step = self.sample.sample_rate as f64 / sr;
        let down = if leaving { (1.0 / (FADE_SECS * sr)) as f32 } else { 0.0 };
        let dv = (v1 - v0) / (out.len() / 2).max(1) as f32;
        let mut vol = v0;
        let view = self.sample.view();
        for f in out.chunks_exact_mut(2) {
            vol += dv;
            self.gain -= down;
            if self.pos >= end || self.gain <= 0.0 {
                return false;
            }
            let i = self.pos as isize;
            let t = (self.pos - i as f64) as f32;
            let (a, b, c, d) = (view.frame(i - 1), view.frame(i), view.frame(i + 1), view.frame(i + 2));
            let g = self.gain * vol;
            f[0] += hermite(a.0, b.0, c.0, d.0, t) * g;
            f[1] += hermite(a.1, b.1, c.1, d.1, t) * g;
            self.pos += step;
        }
        true
    }
}

/// Says one phrase at a time (on the audio thread).
pub(crate) struct Announcer {
    now: Option<Speech>,
    /// The one before it, fading out.
    leaving: Option<Speech>,
    volume: f32,
    volume_now: f32,
    /// The music's gain now.
    duck: f32,
    sr: f64,
}

/// 0…1 (a command from outside may hold anything).
fn part(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        1.0
    }
}

impl Announcer {
    pub fn new(sr: f64) -> Announcer {
        Announcer { now: None, leaving: None, volume: 1.0, volume_now: 1.0, duck: 1.0, sr }
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.sr = sr;
    }

    pub fn handle(&mut self, cmd: AnnounceCmd, trash: &mut impl FnMut(Arc<Track>)) {
        match cmd {
            AnnounceCmd::Play { sample, phones, over, duck, volume } => {
                let silent = self.now.is_none() && self.leaving.is_none();
                self.leave(trash);
                self.now = Some(Speech { sample, pos: 0.0, gain: 1.0, phones, over, duck: part(duck) });
                self.volume = part(volume).powi(2);
                if silent {
                    self.volume_now = self.volume;
                }
            }
            AnnounceCmd::Volume(v) => self.volume = part(v).powi(2),
            AnnounceCmd::Stop => self.leave(trash),
        }
    }

    /// What is being said fades out. (One still fading then goes at once:
    /// it had a hundredth of a second.)
    fn leave(&mut self, trash: &mut impl FnMut(Arc<Track>)) {
        if let Some(s) = self.now.take() {
            if let Some(old) = self.leaving.replace(s) {
                trash(old.sample);
            }
        }
    }

    /// What the music should do for what is said in the hall, if anything is.
    pub fn over_in_hall(&self) -> Option<Over> {
        self.now.as_ref().filter(|s| !s.phones).map(|s| s.over)
    }

    /// The music's gain at the start and at the end of a block of `n`
    /// frames; `on`: it is to go down.
    pub fn duck(&mut self, on: bool, n: usize) -> (f32, f32) {
        let to = self.now.as_ref().filter(|_| on).map_or(1.0, |s| s.duck);
        let from = self.duck;
        let by = |secs: f64| (n as f64 / (secs * self.sr)) as f32;
        self.duck = if to < from { (from - by(DOWN_SECS)).max(to) } else { (from + by(UP_SECS)).min(to) };
        (from, self.duck)
    }

    /// Add what is said to the hall's or the headphones' sound; whether
    /// there was any for each.
    pub fn render(&mut self, hall: &mut [f32], phones: &mut [f32], trash: &mut impl FnMut(Arc<Track>)) -> (bool, bool) {
        let mut heard = (false, false);
        let vol = (self.volume_now, self.volume);
        for (slot, leaving) in [(&mut self.now, false), (&mut self.leaving, true)] {
            let Some(s) = slot else { continue };
            let out = if s.phones { &mut *phones } else { &mut *hall };
            if s.phones {
                heard.1 = true;
            } else {
                heard.0 = true;
            }
            if !s.render(out, self.sr, vol, leaving) {
                if let Some(s) = slot.take() {
                    trash(s.sample);
                }
            }
        }
        self.volume_now = self.volume;
        heard
    }

    pub fn publish(&self, shared: &Shared) {
        let (on, progress) = match &self.now {
            Some(s) => (if s.phones { 2 } else { 1 }, (s.pos / s.sample.frames().max(1) as f64).min(1.0) as f32),
            None => (0, 0.0),
        };
        shared.announce_progress.store(progress.to_bits(), Relaxed);
        shared.announce.store(on, Relaxed);
    }
}

// ----------------------------------------------------- making it ready --

/// Level of the phrase, dBFS (RMS of what is said, without the pauses).
const LEVEL: f32 = -16.0;
/// At most so much louder, dB: a quiet recording's noise is not speech.
const MAX_GAIN: f32 = 24.0;
/// Quieter than this at the ends is cut; than this inside is a pause.
const EDGE: f32 = -50.0;
const PAUSE: f32 = -40.0;
/// Silence before it: the music is down before the first word.
const BEFORE_SECS: f64 = 0.15;
const AFTER_SECS: f64 = 0.05;
const ECHO_SECS: f64 = 0.25;
const ECHO_GAIN: f32 = 0.35;
const ECHOES: i32 = 4;

fn db(v: f32) -> f32 {
    10f32.powf(v / 20.0)
}

/// Mean squares of 10 ms windows.
fn windows(buf: &[f32], sr: u32) -> Vec<f32> {
    let w = (sr as usize / 100).max(1) * 2;
    buf.chunks(w).map(|c| c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).collect()
}

/// Make a phrase ready to be said. Off the audio thread. `pitch`: in
/// semitones. None: nothing is heard in it.
pub fn prepare(t: &Track, pitch: f64, echo: bool) -> Option<Track> {
    let sr = t.sample_rate;
    let mut buf = t.to_vec();
    // (A float file may hold anything; one such sample would reach the hall.)
    for x in &mut buf {
        if !x.is_finite() {
            *x = 0.0;
        }
    }
    let edge = db(EDGE).powi(2);
    let loud = windows(&buf, sr);
    let first = loud.iter().position(|&p| p >= edge)?;
    let last = loud.iter().rposition(|&p| p >= edge)?;
    let w = (sr as usize / 100).max(1) * 2;
    buf.truncate((last + 1) * w);
    buf.drain(..first * w);
    if pitch != 0.0 && pitch.is_finite() {
        buf = crate::stretch::transpose(&buf, sr, pitch);
    }

    let pause = db(PAUSE).powi(2);
    let (sum, n) = windows(&buf, sr).into_iter().filter(|&p| p > pause).fold((0.0, 0), |(s, n), p| (s + p, n + 1));
    // (All of it that quiet needs more than the most there is.)
    let gain = if n > 0 { (db(LEVEL) / (sum / n as f32).sqrt()).min(db(MAX_GAIN)) } else { db(MAX_GAIN) };
    let frames = |secs: f64| (secs * sr as f64).round() as usize * 2;
    let (from, len) = (frames(BEFORE_SECS), buf.len());
    let tail = if echo { frames(ECHO_SECS) * ECHOES as usize } else { 0 };
    let mut out = vec![0.0; from + len + tail + frames(AFTER_SECS)];
    for k in 0..=if echo { ECHOES } else { 0 } {
        let g = gain * ECHO_GAIN.powi(k);
        let at = from + frames(ECHO_SECS) * k as usize;
        for (o, x) in out[at..at + len].iter_mut().zip(&buf) {
            *o += x * g;
        }
    }
    Limiter::new(sr as f64).process(&mut out);
    Some(Track::new(sr, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48000;

    /// A tone of `level` between silences (seconds: before, tone, after).
    fn tone(level: f32, [a, b, c]: [f64; 3]) -> Track {
        let at = |s: f64| (s * SR as f64) as usize;
        let mut v = vec![0.0; at(a) * 2];
        for i in 0..at(b) {
            let x = (i as f64 * 220.0 * std::f64::consts::TAU / SR as f64).sin() as f32 * level;
            v.extend([x, x]);
        }
        v.resize(v.len() + at(c) * 2, 0.0);
        Track::new(SR, v)
    }

    fn rms_db(buf: &[f32]) -> f32 {
        10.0 * (buf.iter().map(|x| x * x).sum::<f32>() / buf.len() as f32).log10()
    }

    #[test]
    fn a_phrase_is_trimmed_and_brought_to_level() {
        for level in [0.05, 0.9] {
            let t = prepare(&tone(level, [0.5, 1.0, 0.7]), 0.0, false).unwrap();
            // 150 ms before it and 50 after, whatever silence there was.
            assert!((t.duration() - 1.2).abs() < 0.025, "{}", t.duration());
            let v = t.to_vec();
            let at = |s: f64| (s * SR as f64) as usize * 2;
            assert!(v[..at(0.145)].iter().all(|&x| x == 0.0));
            let said = rms_db(&v[at(0.2)..at(1.1)]);
            assert!((said + 16.0).abs() < 1.0, "{level}: {said} dB");
            assert!(v.iter().all(|x| x.abs() <= 0.971));
        }
        // Too quiet to be brought all the way: noise is not made speech.
        let t = prepare(&tone(0.008, [0.0, 1.0, 0.0]), 0.0, false).unwrap().to_vec();
        let said = rms_db(&t[SR as usize..SR as usize * 2]);
        assert!((said - (-42.0 - 3.0 + 24.0)).abs() < 1.0, "{said} dB");
    }

    #[test]
    fn nothing_said_is_nothing() {
        assert!(prepare(&Track::new(SR, vec![0.001; 9600]), 0.0, true).is_none());
        assert!(prepare(&Track::new(SR, Vec::new()), 3.0, false).is_none());
        // Broken samples are silence, not noise (or worse, in the limiter).
        assert!(prepare(&Track::new(SR, vec![f32::NAN; 9600]), 0.0, false).is_none());
        let mut v = tone(0.3, [0.0, 0.5, 0.0]).to_vec();
        v[4800] = f32::INFINITY;
        assert!(prepare(&Track::new(SR, v), 0.0, true).unwrap().to_vec().iter().all(|x| x.abs() <= 0.971));
    }

    #[test]
    fn echo_and_pitch() {
        let dry = prepare(&tone(0.3, [0.0, 0.2, 0.0]), 0.0, false).unwrap();
        let wet = prepare(&tone(0.3, [0.0, 0.2, 0.0]), 0.0, true).unwrap();
        assert!((wet.duration() - dry.duration() - 1.0).abs() < 1e-3);
        let v = wet.to_vec();
        let level = |a: f64| rms_db(&v[(a * SR as f64) as usize * 2..((a + 0.1) * SR as f64) as usize * 2]);
        // Each echo is 0.35 of the one before: -9.1 dB.
        for k in 0..4 {
            let step = level(0.2 + 0.25 * (k + 1) as f64) - level(0.2 + 0.25 * k as f64);
            assert!((step + 9.1).abs() < 0.7, "echo {k}: {step} dB");
        }
        let crossings = |t: &Track| t.to_vec().chunks_exact(2).map(|f| f[0]).collect::<Vec<_>>().windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f64;
        let long = tone(0.3, [0.0, 1.0, 0.0]);
        let up = crossings(&prepare(&long, 6.0, false).unwrap()) / crossings(&prepare(&long, 0.0, false).unwrap());
        assert!((up - 2f64.powf(0.5)).abs() < 0.05, "{up}");
    }

    #[test]
    fn a_new_phrase_takes_the_place_of_the_old() {
        let mut a = Announcer::new(SR as f64);
        let mut gone = Vec::new();
        let play = |t: &Arc<Track>, phones| AnnounceCmd::Play { sample: t.clone(), phones, over: Over::Duck, duck: 0.25, volume: 1.0 };
        let t: Vec<Arc<Track>> = (0..3).map(|_| Arc::new(Track::new(SR, vec![0.5; SR as usize]))).collect();
        a.handle(play(&t[0], false), &mut |t| gone.push(t.id));
        let (mut hall, mut phones) = (vec![0.0; 256], vec![0.0; 256]);
        assert_eq!(a.render(&mut hall, &mut phones, &mut |t| gone.push(t.id)), (true, false));
        assert!((hall[200] - 0.5).abs() < 1e-3 && phones.iter().all(|&x| x == 0.0));
        // To the headphones: the old one fades where it was.
        a.handle(play(&t[1], true), &mut |t| gone.push(t.id));
        assert_eq!(a.over_in_hall(), None, "nothing to make way for");
        hall.fill(0.0);
        assert_eq!(a.render(&mut hall, &mut phones, &mut |t| gone.push(t.id)), (true, true));
        assert!(hall[0] > 0.4 && hall[0] > hall[254] && hall[254] > 0.0);
        assert!((phones[100] - 0.5).abs() < 1e-3);
        // A third one at once: the first is let go of, the second fades.
        a.handle(play(&t[2], false), &mut |t| gone.push(t.id));
        assert_eq!(gone, [t[0].id]);
        for _ in 0..8 {
            a.render(&mut hall, &mut phones, &mut |t| gone.push(t.id));
        }
        assert_eq!(gone, [t[0].id, t[1].id]);
        a.handle(AnnounceCmd::Stop, &mut |t| gone.push(t.id));
        for _ in 0..8 {
            a.render(&mut hall, &mut phones, &mut |t| gone.push(t.id));
        }
        assert_eq!(gone, [t[0].id, t[1].id, t[2].id]);
        assert_eq!(a.render(&mut hall, &mut phones, &mut |t| gone.push(t.id)), (false, false));
    }
}
