//! The sampler: short sounds on pads, played over the master after the
//! crossfader. Loop samples follow the tempo and beat of the deck the
//! audience hears.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::status::Shared;
use crate::track::Track;

/// Pads in a sampler bank (and voices the engine holds).
pub const SAMPLER_PADS: usize = 8;

/// Voices still fading out after a restart or a stop.
const RELEASING: usize = 8;
const FADE_IN_SECS: f32 = 0.002;
const FADE_OUT_SECS: f32 = 0.012;
/// How far a loop sample may speed up or slow down to get back on the beat.
const MAX_CORRECTION: f64 = 0.06;
/// Seconds a loop sample takes to close a phase error.
const CORRECTION_SECS: f64 = 0.25;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SampleMode {
    /// Plays once, at its own speed.
    #[default]
    Drop,
    /// Repeats; with a BPM it locks to the tempo and beat of the playing deck.
    Loop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Trigger {
    /// Every press starts it again from the top.
    #[default]
    Stutter,
    /// A press starts it, the next one stops it.
    OnOff,
    /// Plays while the pad is held.
    Hold,
    /// Runs on silently; heard while the pad is held.
    Unmute,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PadSettings {
    pub mode: SampleMode,
    pub trigger: Trigger,
    /// 0 … 1 (fader law).
    pub volume: f32,
    /// Tempo of a loop sample, to match it to the playing deck.
    pub bpm: Option<f64>,
    /// The part of the sample that plays, as fractions of its length.
    #[serde(default)]
    pub start: f32,
    #[serde(default = "whole")]
    pub end: f32,
}

fn whole() -> f32 {
    1.0
}

impl Default for PadSettings {
    fn default() -> Self {
        PadSettings { mode: SampleMode::Drop, trigger: Trigger::Stutter, volume: 1.0, bpm: None, start: 0.0, end: 1.0 }
    }
}

impl PadSettings {
    /// The trimmed part of a sample `frames` long, in frames.
    pub fn span(&self, frames: usize) -> (f64, f64) {
        let f = frames as f64;
        let lo = (self.start as f64 * f).floor().clamp(0.0, (f - 2.0).max(0.0));
        let hi = (self.end as f64 * f).round().clamp(lo + 2.0_f64.min(f), f);
        (lo, hi)
    }
}

pub enum SamplerCmd {
    /// Put a sample on a pad (or empty it). A sample still playing there
    /// fades out.
    Load { pad: usize, sample: Option<Arc<Track>>, settings: PadSettings },
    Settings { pad: usize, settings: PadSettings },
    PadDown(usize),
    PadUp(usize),
    Stop(usize),
    StopAll,
    Volume(f32),
    /// Sampler in the headphones.
    Pfl(bool),
    /// Play through this deck's channel (EQ, filter, effects, fader), or
    /// straight into the master.
    Route(Option<usize>),
}

/// The deck loop samples follow, at the start of a block.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Tempo {
    /// Its beat position (beats since its grid's first beat).
    pub beat: f64,
    /// Beats per output frame.
    pub step: f64,
}

/// Tempo of a loop sample from its length alone: the number of beats (a
/// power of two) that puts it between 80 and 160 BPM. Loops are cut to whole
/// bars, so this is right for nearly every loop file.
pub fn loop_bpm(secs: f64) -> Option<f64> {
    if !(0.2..=120.0).contains(&secs) {
        return None;
    }
    let mut beats = 1.0;
    while beats * 60.0 / secs < 80.0 {
        beats *= 2.0;
    }
    Some(beats * 60.0 / secs)
}

struct Voice {
    sample: Arc<Track>,
    /// Position in sample frames, within `lo .. hi` (the trimmed part).
    pos: f64,
    lo: f64,
    hi: f64,
    gain: f32,
    /// 1 = heard, 0 = fading out (or muted, if `keep`).
    target: f32,
    /// Stays alive while silent (an unmute sample between presses).
    keep: bool,
    looping: bool,
    /// Sample frames per beat, for a loop that follows the deck.
    beat_frames: f64,
    /// Speed when not following a deck, relative to the sample's own.
    rate: f64,
    vol: f32,
}

impl Voice {
    fn ended(&self) -> bool {
        !self.keep && self.target == 0.0 && self.gain == 0.0
    }

    /// Add this voice into `out`; false once it has finished.
    fn render(&mut self, out: &mut [f32], out_sr: f32, vol: f32, tempo: Option<Tempo>) -> bool {
        let (lo, hi) = (self.lo, self.hi);
        if hi - lo < 2.0 {
            return false;
        }
        let n = out.len() / 2;
        let own = self.sample.sample_rate as f64 / out_sr as f64;
        let step = match tempo {
            Some(t) if self.beat_frames > 0.0 => {
                // Follow the deck, easing back onto its beat.
                let mut err = (t.beat - (self.pos - lo) / self.beat_frames).rem_euclid(1.0);
                if err > 0.5 {
                    err -= 1.0;
                }
                let per_sec = t.step * out_sr as f64;
                let fix = (err / (CORRECTION_SECS * per_sec)).clamp(-MAX_CORRECTION, MAX_CORRECTION);
                let s = self.beat_frames * t.step * (1.0 + fix);
                self.rate = s / own;
                s
            }
            _ => own * self.rate,
        };
        let up = 1.0 / (FADE_IN_SECS * out_sr);
        let down = 1.0 / (FADE_OUT_SECS * out_sr);
        let dv = (vol - self.vol) / n.max(1) as f32;
        let samples = &self.sample.samples;
        for f in out.chunks_exact_mut(2) {
            if self.gain < self.target {
                self.gain = (self.gain + up).min(self.target);
            } else if self.gain > self.target {
                self.gain = (self.gain - down).max(self.target);
            }
            self.vol += dv;
            if self.gain > 0.0 {
                let i = self.pos as usize;
                let frac = (self.pos - i as f64) as f32;
                let j = if ((i + 1) as f64) < hi { i + 1 } else if self.looping { lo as usize } else { i };
                let (a, b) = (i * 2, j * 2);
                let g = self.gain * self.vol;
                f[0] += (samples[a] + (samples[b] - samples[a]) * frac) * g;
                f[1] += (samples[a + 1] + (samples[b + 1] - samples[a + 1]) * frac) * g;
            }
            self.pos += step;
            if self.pos >= hi {
                if self.looping {
                    let len = hi - lo;
                    self.pos = lo + (self.pos - lo).rem_euclid(len);
                } else {
                    return false;
                }
            }
            if self.ended() {
                return false;
            }
        }
        self.vol = vol;
        true
    }
}

#[derive(Default)]
struct Pad {
    sample: Option<Arc<Track>>,
    settings: PadSettings,
    voice: Option<Voice>,
}

pub(crate) struct Sampler {
    pads: [Pad; SAMPLER_PADS],
    releasing: [Option<Voice>; RELEASING],
    pub volume: f32,
    pub pfl: bool,
    pub route: Option<usize>,
    sr: f32,
    peak: (f32, f32),
}

fn gain(v: f32) -> f32 {
    v * v
}

impl Sampler {
    pub fn new(sr: f64) -> Self {
        Sampler {
            pads: Default::default(),
            releasing: Default::default(),
            volume: 0.8,
            pfl: false,
            route: None,
            sr: sr as f32,
            peak: (0.0, 0.0),
        }
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.sr = sr as f32;
    }

    pub fn handle(&mut self, cmd: SamplerCmd, tempo: Option<Tempo>, trash: &mut impl FnMut(Arc<Track>)) {
        match cmd {
            SamplerCmd::Load { pad, sample, settings } if pad < SAMPLER_PADS => {
                self.release(pad, trash);
                let p = &mut self.pads[pad];
                if let Some(old) = std::mem::replace(&mut p.sample, sample) {
                    trash(old);
                }
                p.settings = sanitize(settings);
            }
            SamplerCmd::Settings { pad, settings } if pad < SAMPLER_PADS => {
                let p = &mut self.pads[pad];
                let s = sanitize(settings);
                if let Some(v) = &mut p.voice {
                    v.looping = s.mode == SampleMode::Loop;
                    let (lo, hi) = s.span(v.sample.frames);
                    v.lo = lo;
                    v.hi = hi;
                    if !(lo..hi).contains(&v.pos) {
                        v.pos = lo;
                    }
                    if s.trigger != Trigger::Unmute && v.keep {
                        v.keep = false;
                        v.target = 1.0;
                    }
                }
                let relock = p.settings.mode != s.mode
                    || p.settings.bpm != s.bpm
                    || (s.mode == SampleMode::Loop && (p.settings.start, p.settings.end) != (s.start, s.end));
                p.settings = s;
                if relock && p.voice.is_some() {
                    self.start(pad, tempo, trash);
                }
            }
            SamplerCmd::PadDown(pad) if pad < SAMPLER_PADS => {
                let p = &mut self.pads[pad];
                match p.settings.trigger {
                    Trigger::OnOff if p.voice.is_some() => self.release(pad, trash),
                    Trigger::Unmute if p.voice.is_some() => {
                        if let Some(v) = &mut p.voice {
                            v.target = 1.0;
                        }
                    }
                    _ => self.start(pad, tempo, trash),
                }
            }
            SamplerCmd::PadUp(pad) if pad < SAMPLER_PADS => {
                let p = &mut self.pads[pad];
                match p.settings.trigger {
                    Trigger::Hold => self.release(pad, trash),
                    Trigger::Unmute => {
                        if let Some(v) = &mut p.voice {
                            v.target = 0.0;
                        }
                    }
                    _ => {}
                }
            }
            SamplerCmd::Stop(pad) if pad < SAMPLER_PADS => self.release(pad, trash),
            SamplerCmd::StopAll => {
                for pad in 0..SAMPLER_PADS {
                    self.release(pad, trash);
                }
            }
            SamplerCmd::Volume(v) => self.volume = v.clamp(0.0, 1.0),
            SamplerCmd::Pfl(on) => self.pfl = on,
            SamplerCmd::Route(deck) => self.route = deck,
            _ => {}
        }
    }

    /// Start pad `pad` from the top, or in step with the deck's beat for a
    /// loop with a tempo. Whatever it was playing fades out.
    fn start(&mut self, pad: usize, tempo: Option<Tempo>, trash: &mut impl FnMut(Arc<Track>)) {
        self.release(pad, trash);
        let p = &mut self.pads[pad];
        let Some(sample) = &p.sample else { return };
        let s = p.settings;
        let looping = s.mode == SampleMode::Loop;
        let (lo, hi) = s.span(sample.frames);
        let (mut beat_frames, mut pos) = (0.0, lo);
        if let (true, Some(bpm)) = (looping, s.bpm) {
            let secs = (hi - lo) / sample.sample_rate.max(1) as f64;
            let beats = (secs * bpm / 60.0).round().max(1.0);
            beat_frames = (hi - lo) / beats;
            if let Some(t) = tempo {
                pos = lo + t.beat.rem_euclid(beats) * beat_frames;
            }
        }
        p.voice = Some(Voice {
            sample: sample.clone(),
            pos,
            lo,
            hi,
            gain: 0.0,
            target: 1.0,
            keep: s.trigger == Trigger::Unmute,
            looping,
            beat_frames,
            rate: 1.0,
            vol: gain(s.volume),
        });
    }

    /// Fade out what pad `pad` is playing.
    fn release(&mut self, pad: usize, trash: &mut impl FnMut(Arc<Track>)) {
        let Some(mut v) = self.pads[pad].voice.take() else { return };
        v.keep = false;
        v.target = 0.0;
        if v.gain == 0.0 {
            trash(v.sample);
            return;
        }
        let slot = match self.releasing.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                // All busy: cut the quietest.
                let i = (0..RELEASING)
                    .min_by(|&a, &b| {
                        let g = |k: usize| self.releasing[k].as_ref().map_or(0.0, |v| v.gain);
                        g(a).total_cmp(&g(b))
                    })
                    .unwrap_or(0);
                if let Some(old) = self.releasing[i].take() {
                    trash(old.sample);
                }
                i
            }
        };
        self.releasing[slot] = Some(v);
    }

    /// Render the sampler into `mix` (at its volume) and, with PFL, add it
    /// to the cue bus. False when nothing plays (`mix` is then silent).
    pub fn render(&mut self, mix: &mut [f32], phones: &mut [f32], tempo: Option<Tempo>, trash: &mut impl FnMut(Arc<Track>)) -> bool {
        mix.fill(0.0);
        let mut any = false;
        for p in &mut self.pads {
            if let Some(v) = &mut p.voice {
                any = true;
                if !v.render(mix, self.sr, gain(p.settings.volume), tempo) {
                    if let Some(v) = p.voice.take() {
                        trash(v.sample);
                    }
                }
            }
        }
        for slot in &mut self.releasing {
            if let Some(v) = slot {
                any = true;
                let vol = v.vol;
                if !v.render(mix, self.sr, vol, tempo) {
                    if let Some(v) = slot.take() {
                        trash(v.sample);
                    }
                }
            }
        }
        if !any {
            return false;
        }
        let g = gain(self.volume);
        let (mut pl, mut pr) = self.peak;
        for (h, s) in phones.chunks_exact_mut(2).zip(mix.chunks_exact_mut(2)) {
            s[0] *= g;
            s[1] *= g;
            pl = pl.max(s[0].abs());
            pr = pr.max(s[1].abs());
            if self.pfl {
                h[0] += s[0];
                h[1] += s[1];
            }
        }
        self.peak = (pl, pr);
        true
    }

    /// Add the sampler into the master and (with PFL) the cue bus.
    #[cfg(test)]
    pub fn process(
        &mut self,
        mix: &mut [f32],
        master: &mut [f32],
        phones: &mut [f32],
        tempo: Option<Tempo>,
        trash: &mut impl FnMut(Arc<Track>),
    ) {
        if self.render(mix, phones, tempo, trash) {
            for (m, s) in master.iter_mut().zip(mix.iter()) {
                *m += s;
            }
        }
    }

    pub fn publish(&mut self, s: &Shared) {
        let (mut playing, mut audible) = (0u32, 0u32);
        for (i, p) in self.pads.iter().enumerate() {
            let progress = match &p.voice {
                Some(v) => {
                    playing |= 1 << i;
                    if v.target > 0.0 {
                        audible |= 1 << i;
                    }
                    ((v.pos - v.lo) / (v.hi - v.lo).max(1.0)) as f32
                }
                None => 0.0,
            };
            s.sampler_progress[i].store(progress.to_bits(), Relaxed);
        }
        let loaded = self.pads.iter().enumerate().fold(0u32, |b, (i, p)| b | ((p.sample.is_some() as u32) << i));
        s.sampler_loaded.store(loaded, Relaxed);
        s.sampler_playing.store(playing, Relaxed);
        s.sampler_audible.store(audible, Relaxed);
        s.sampler_peak[0].raise(self.peak.0);
        s.sampler_peak[1].raise(self.peak.1);
        self.peak = (0.0, 0.0);
    }
}

fn sanitize(mut s: PadSettings) -> PadSettings {
    s.volume = if s.volume.is_finite() { s.volume.clamp(0.0, 1.0) } else { 1.0 };
    s.bpm = s.bpm.filter(|b| b.is_finite() && (20.0..=400.0).contains(b));
    let fin = |v: f32, d: f32| if v.is_finite() { v.clamp(0.0, 1.0) } else { d };
    s.start = fin(s.start, 0.0);
    s.end = fin(s.end, 1.0);
    if s.end <= s.start {
        (s.start, s.end) = (0.0, 1.0);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48000.0;
    const BLOCK: usize = 256;

    /// A sample whose left channel counts its own frames, so the output says
    /// which frame is playing.
    fn ramp(secs: f64) -> Arc<Track> {
        let n = (secs * SR) as usize;
        let samples = (0..n).flat_map(|i| [i as f32 / n as f32, 0.25]).collect();
        Arc::new(Track::new(SR as u32, samples))
    }

    struct Rig {
        s: Sampler,
        trash: Vec<Arc<Track>>,
    }

    impl Rig {
        fn new() -> Self {
            let mut s = Sampler::new(SR);
            s.volume = 1.0;
            Rig { s, trash: Vec::new() }
        }
        fn cmd(&mut self, c: SamplerCmd) {
            self.cmd_at(c, None);
        }
        fn cmd_at(&mut self, c: SamplerCmd, tempo: Option<Tempo>) {
            let t = &mut self.trash;
            self.s.handle(c, tempo, &mut |a| t.push(a));
        }
        fn load(&mut self, pad: usize, sample: Arc<Track>, settings: PadSettings) {
            self.cmd(SamplerCmd::Load { pad, sample: Some(sample), settings });
        }
        /// Render `secs`; returns the master's left and right channels.
        fn run(&mut self, secs: f64, mut tempo: Option<Tempo>) -> (Vec<f32>, Vec<f32>) {
            let (mut l, mut r) = (Vec::new(), Vec::new());
            let blocks = (secs * SR / BLOCK as f64).round() as usize;
            let (mut mix, mut m, mut h) = (vec![0.0; BLOCK * 2], vec![0.0; BLOCK * 2], vec![0.0; BLOCK * 2]);
            for _ in 0..blocks {
                m.fill(0.0);
                h.fill(0.0);
                let t = &mut self.trash;
                self.s.process(&mut mix, &mut m, &mut h, tempo, &mut |a| t.push(a));
                for f in m.chunks_exact(2) {
                    l.push(f[0]);
                    r.push(f[1]);
                }
                if let Some(t) = &mut tempo {
                    t.beat += t.step * BLOCK as f64;
                }
            }
            (l, r)
        }
        fn playing(&self, pad: usize) -> bool {
            self.s.pads[pad].voice.is_some()
        }
    }

    fn settings(mode: SampleMode, trigger: Trigger) -> PadSettings {
        PadSettings { mode, trigger, ..PadSettings::default() }
    }

    #[test]
    fn drop_plays_once_and_frees_its_voice() {
        let mut r = Rig::new();
        r.load(0, ramp(0.5), PadSettings::default());
        r.cmd(SamplerCmd::PadDown(0));
        let (_, right) = r.run(0.3, None);
        assert!((right[1000] - 0.25).abs() < 1e-3);
        assert!(r.playing(0));
        r.run(0.3, None);
        assert!(!r.playing(0), "finished");
        assert_eq!(r.trash.len(), 1, "its reference went to the garbage queue");
    }

    #[test]
    fn stutter_restarts_and_on_off_toggles() {
        let mut r = Rig::new();
        r.load(0, ramp(1.0), PadSettings::default());
        r.cmd(SamplerCmd::PadDown(0));
        let (a, _) = r.run(0.5, None);
        r.cmd(SamplerCmd::PadDown(0));
        let (b, _) = r.run(0.1, None);
        assert!(a[a.len() - 1] > 0.45);
        // The new start fades in under the old one fading out.
        assert!(b[2000] < 0.1, "{}", b[2000]);

        r.load(1, ramp(1.0), settings(SampleMode::Loop, Trigger::OnOff));
        r.cmd(SamplerCmd::PadDown(1));
        r.cmd(SamplerCmd::PadUp(1));
        r.run(0.1, None);
        assert!(r.playing(1));
        r.cmd(SamplerCmd::PadDown(1));
        r.run(0.05, None);
        assert!(!r.playing(1));
    }

    #[test]
    fn hold_and_unmute() {
        let mut r = Rig::new();
        r.load(0, ramp(1.0), settings(SampleMode::Loop, Trigger::Hold));
        r.cmd(SamplerCmd::PadDown(0));
        r.run(0.1, None);
        r.cmd(SamplerCmd::PadUp(0));
        let (_, right) = r.run(0.05, None);
        assert!(!r.playing(0));
        assert_eq!(right[right.len() - 1], 0.0);

        r.load(1, ramp(1.0), settings(SampleMode::Loop, Trigger::Unmute));
        r.cmd(SamplerCmd::PadDown(1));
        r.run(0.2, None);
        r.cmd(SamplerCmd::PadUp(1));
        let (_, right) = r.run(0.2, None);
        assert!(r.playing(1), "runs on muted");
        assert_eq!(right[right.len() - 1], 0.0);
        r.cmd(SamplerCmd::PadDown(1));
        let (left, _) = r.run(0.05, None);
        // Back in at 0.4 s, not from the top.
        assert!((left[left.len() - 1] - 0.45).abs() < 0.01, "{}", left[left.len() - 1]);
        r.cmd(SamplerCmd::Stop(1));
        r.run(0.05, None);
        assert!(!r.playing(1));
    }

    #[test]
    fn loops_lock_to_the_deck_tempo_and_beat() {
        // A 4-beat loop at 120 BPM (2 s) against a deck at 150 BPM that is
        // 2.5 beats in: it starts half way through and runs 25 % faster.
        let mut r = Rig::new();
        let s = PadSettings { bpm: Some(120.0), ..settings(SampleMode::Loop, Trigger::OnOff) };
        r.load(0, ramp(2.0), s);
        let tempo = Tempo { beat: 2.5, step: 150.0 / 60.0 / SR };
        r.cmd_at(SamplerCmd::PadDown(0), Some(tempo));
        let (l, _) = r.run(0.4, Some(tempo));
        // 0.4 s later the deck is at beat 3.5: 7/8 through the loop.
        let last = l[l.len() - 1];
        assert!((last - 0.875).abs() < 0.003, "{last}");
    }

    #[test]
    fn loops_drift_back_onto_the_beat() {
        // A quarter beat behind (as after a deck jump), the loop catches up
        // in a couple of seconds without jumping.
        let mut r = Rig::new();
        let s = PadSettings { bpm: Some(120.0), ..settings(SampleMode::Loop, Trigger::OnOff) };
        r.load(0, ramp(2.0), s);
        let step = 120.0 / 60.0 / SR;
        r.cmd_at(SamplerCmd::PadDown(0), Some(Tempo { beat: 0.0, step }));
        let (l, _) = r.run(3.0, Some(Tempo { beat: 0.25, step }));
        let max_jump = l.windows(2).skip(200).map(|w| (w[1] - w[0]).abs()).filter(|d| *d < 0.1).fold(0.0, f32::max); // (the ramp's own seam aside)
        assert!(max_jump < 2e-5 * 1.1, "{max_jump}");
        // Deck at beat 0.25 + 6 = 6.25 → 2.25 beats into the loop.
        let last = l[l.len() - 1];
        assert!((last - 2.25 / 4.0).abs() < 0.003, "{last}");
    }

    #[test]
    fn replacing_a_playing_sample_fades_it_out() {
        let mut r = Rig::new();
        r.load(0, ramp(1.0), PadSettings::default());
        r.cmd(SamplerCmd::PadDown(0));
        r.run(0.1, None);
        r.load(0, ramp(1.0), PadSettings::default());
        let (_, right) = r.run(0.05, None);
        assert!(right[0] > 0.2 && right[right.len() - 1] == 0.0);
        assert_eq!(r.trash.len(), 2, "old sample and its voice");
    }

    #[test]
    fn volume_and_pfl() {
        let mut r = Rig::new();
        r.load(0, ramp(1.0), PadSettings { volume: 0.5, ..PadSettings::default() });
        r.cmd(SamplerCmd::Volume(0.5));
        r.cmd(SamplerCmd::Pfl(true));
        r.cmd(SamplerCmd::PadDown(0));
        let (mut mix, mut m, mut h) = (vec![0.0; 2048], vec![0.0; 2048], vec![0.0; 2048]);
        let t = &mut r.trash;
        r.s.process(&mut mix, &mut m, &mut h, None, &mut |a| t.push(a));
        assert!((m[2001] - 0.25 * 0.25 * 0.25).abs() < 1e-4, "{}", m[2001]);
        assert_eq!(m[2001], h[2001]);
    }

    #[test]
    fn loop_tempo_from_length() {
        assert!((loop_bpm(2.0).unwrap() - 120.0).abs() < 1e-9); // 4 beats
        assert!((loop_bpm(7.5).unwrap() - 128.0).abs() < 1e-9); // 16 beats
        assert!((loop_bpm(0.5).unwrap() - 120.0).abs() < 1e-9); // 1 beat
        assert_eq!(loop_bpm(0.05), None);
    }

    #[test]
    fn trimmed_sample_plays_and_loops_only_its_part() {
        let mut r = Rig::new();
        let s = PadSettings { start: 0.25, end: 0.5, ..settings(SampleMode::Loop, Trigger::OnOff) };
        r.load(0, ramp(1.0), s);
        r.cmd(SamplerCmd::PadDown(0));
        let (l, _) = r.run(0.6, None);
        // Past the fade-in: always inside the trimmed quarter.
        assert!(l[200..].iter().all(|&v| (0.249..0.501).contains(&v)), "outside the trim");
        let wraps = l.windows(2).filter(|w| w[1] < w[0] - 0.1).count();
        assert_eq!(wraps, 2, "a quarter second loop, twice in 0.6 s");
        // Trimming a one-shot stops it at the end mark.
        let mut r = Rig::new();
        r.load(1, ramp(1.0), PadSettings { end: 0.1, ..PadSettings::default() });
        r.cmd(SamplerCmd::PadDown(1));
        r.run(0.15, None);
        assert!(!r.playing(1));
    }

}
