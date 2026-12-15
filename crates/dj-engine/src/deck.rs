//! One deck: transport, cues, loops, scratching and its mixer channel strip.
//! Lives on the audio thread; never allocates or frees.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use crate::command::{DeckCmd, XfAssign};
use crate::dsp::{db_to_gain, eq_knob_gain, hermite, DjFilter, IsolatorEq};
use crate::status::DeckStatus;
use crate::track::{Beatgrid, Track};
use crate::HOT_CUES;

/// Crossfade length for jumps, loop wraps, play and pause (declicking).
const XFADE_SECS: f64 = 0.004;
/// How quickly the playhead chases the platter while scratching.
const SCRATCH_CHASE_SECS: f64 = 0.025;
const SCRATCH_SMOOTH_SECS: f64 = 0.003;
/// Fallback beat length when a track has no grid yet (120 BPM).
const DEFAULT_BEAT: f64 = 0.5;

pub(crate) struct Deck {
    track: Option<Arc<Track>>,
    pub grid: Option<Beatgrid>,
    /// Playhead in track frames.
    pos: f64,
    pub playing: bool,
    pub tempo: f64,
    bend: f64,
    /// Cue point in frames.
    cue: f64,
    cue_preview: bool,
    hot_cues: [Option<f64>; HOT_CUES],
    loop_in: Option<f64>,
    loop_out: Option<f64>,
    loop_active: bool,
    pub sync: bool,
    quantize: bool,

    scratching: bool,
    scratch_target: f64,
    scratch_vel: f64,
    scratch_smooth: f64,

    /// Speed of the previous output sample (frames per output sample).
    prev_v: f64,
    xf_pos: f64,
    xf_step: f64,
    xf_left: u32,
    xf_len: u32,

    // Channel strip.
    pub volume: f32,
    gain_db: f32,
    gain_now: f32,
    eq_knobs: [f32; 3],
    filter: f32,
    pub pfl: bool,
    pub xf: XfAssign,
    eq: IsolatorEq,
    filt: DjFilter,

    out_sr: f64,
}

impl Deck {
    pub fn new(sr: f64, xf: XfAssign) -> Self {
        let mut d = Deck {
            track: None,
            grid: None,
            pos: 0.0,
            playing: false,
            tempo: 0.0,
            bend: 0.0,
            cue: 0.0,
            cue_preview: false,
            hot_cues: [None; HOT_CUES],
            loop_in: None,
            loop_out: None,
            loop_active: false,
            sync: false,
            quantize: true,
            scratching: false,
            scratch_target: 0.0,
            scratch_vel: 0.0,
            scratch_smooth: 0.0,
            prev_v: 0.0,
            xf_pos: 0.0,
            xf_step: 0.0,
            xf_left: 0,
            xf_len: 1,
            volume: 1.0,
            gain_db: 0.0,
            gain_now: 1.0,
            eq_knobs: [0.0; 3],
            filter: 0.0,
            pfl: false,
            xf,
            eq: IsolatorEq::new(sr),
            filt: DjFilter::new(sr),
            out_sr: sr,
        };
        d.set_sample_rate(sr);
        d
    }

    pub fn set_sample_rate(&mut self, sr: f64) {
        self.out_sr = sr;
        self.xf_len = ((XFADE_SECS * sr) as u32).max(1);
        self.scratch_smooth = 1.0 - (-1.0 / (SCRATCH_SMOOTH_SECS * sr)).exp();
        self.eq.set_sample_rate(sr);
        self.filt.set_sample_rate(sr);
    }

    fn track_sr(&self) -> f64 {
        self.track.as_ref().map(|t| t.sample_rate as f64).unwrap_or(44100.0)
    }

    fn frames_len(&self) -> f64 {
        self.track.as_ref().map(|t| t.frames as f64).unwrap_or(0.0)
    }

    pub fn pos_secs(&self) -> f64 {
        self.pos / self.track_sr()
    }

    fn to_frames(&self, secs: f64) -> f64 {
        secs * self.track_sr()
    }

    fn beat_len(&self) -> f64 {
        self.grid.map(|g| g.beat_len()).unwrap_or(DEFAULT_BEAT)
    }

    /// BPM after the pitch fader, if the track has a grid.
    pub fn effective_bpm(&self) -> Option<f64> {
        self.grid.map(|g| g.bpm * (1.0 + self.tempo))
    }

    fn moving(&self) -> bool {
        self.prev_v != 0.0
    }

    /// Snap a position (frames) to the nearest beat when quantize is on.
    fn quantized(&self, frames: f64) -> f64 {
        match (self.quantize, self.grid) {
            (true, Some(g)) => self.to_frames(g.nearest_beat(frames / self.track_sr())),
            _ => frames,
        }
    }

    /// Move the playhead, crossfading from the old position if audible.
    pub fn jump(&mut self, frames: f64) {
        let frames = frames.clamp(0.0, self.frames_len());
        if self.moving() {
            self.xf_pos = self.pos;
            self.xf_step = self.prev_v;
            self.xf_left = self.xf_len;
        }
        self.pos = frames;
        if self.scratching {
            self.scratch_target = frames;
        }
    }

    pub fn jump_secs(&mut self, secs: f64) {
        let f = self.to_frames(secs);
        self.jump(f);
    }

    fn loop_len(&self) -> Option<f64> {
        match (self.loop_in, self.loop_out) {
            (Some(a), Some(b)) if b > a => Some(b - a),
            _ => None,
        }
    }

    /// Bring the playhead back inside the loop after it shrank.
    fn fold_into_loop(&mut self) {
        if let (true, Some(a), Some(len)) = (self.loop_active, self.loop_in, self.loop_len()) {
            if self.pos >= a + len {
                let p = a + (self.pos - a) % len;
                self.jump(p);
            }
        }
    }

    fn auto_loop(&mut self, beats: f64) {
        if self.track.is_none() || beats <= 0.0 {
            return;
        }
        let sr = self.track_sr();
        let len = self.to_frames(beats * self.beat_len());
        if self.loop_active {
            if let (Some(a), Some(cur)) = (self.loop_in, self.loop_len()) {
                if (cur - len).abs() < 1.0 {
                    self.loop_active = false;
                } else {
                    self.loop_out = Some(a + len);
                    self.fold_into_loop();
                }
                return;
            }
        }
        let t = self.pos_secs();
        let start = match (self.quantize, self.grid) {
            (true, Some(g)) => {
                // Start on the grid at or just before the playhead, so the
                // loop engages without an audible jump.
                let unit = beats.min(1.0);
                let b = g.beat_at(t) + 1e-6;
                g.time_of((b / unit).floor() * unit)
            }
            _ => t,
        };
        self.loop_in = Some(start * sr);
        self.loop_out = Some(start * sr + len);
        self.loop_active = true;
    }

    /// Handle a command. Returns a track to be freed off the audio thread.
    pub fn handle(&mut self, cmd: DeckCmd) -> Option<Arc<Track>> {
        match cmd {
            DeckCmd::Load(track) => {
                let old = self.track.replace(track);
                self.grid = None;
                self.pos = 0.0;
                self.playing = false;
                self.cue = 0.0;
                self.cue_preview = false;
                self.hot_cues = [None; HOT_CUES];
                self.loop_in = None;
                self.loop_out = None;
                self.loop_active = false;
                self.bend = 0.0;
                self.scratching = false;
                self.scratch_vel = 0.0;
                self.xf_left = 0;
                self.prev_v = 0.0;
                return old;
            }
            DeckCmd::Unload => {
                self.playing = false;
                self.prev_v = 0.0;
                self.xf_left = 0;
                self.grid = None;
                return self.track.take();
            }
            DeckCmd::SetBeatgrid { track_id, grid, auto_cue } => {
                if self.track.as_ref().map(|t| t.id) == Some(track_id) {
                    self.grid = grid;
                    if let Some(c) = auto_cue {
                        if !self.playing && self.pos == 0.0 && self.cue == 0.0 {
                            let f = self.to_frames(c.max(0.0));
                            self.cue = f;
                            self.pos = f;
                        }
                    }
                }
            }
            DeckCmd::Play => {
                if self.track.is_some() && self.pos < self.frames_len() {
                    self.playing = true;
                    self.cue_preview = false;
                }
            }
            DeckCmd::Pause => {
                self.playing = false;
                self.cue_preview = false;
            }
            DeckCmd::TogglePlay => {
                if self.playing && !self.cue_preview {
                    self.playing = false;
                } else if self.track.is_some() && self.pos < self.frames_len() {
                    self.playing = true;
                    self.cue_preview = false;
                }
            }
            DeckCmd::Stop => {
                self.playing = false;
                self.cue_preview = false;
                let c = self.cue;
                self.jump(c);
            }
            DeckCmd::CueDown => {
                self.track.as_ref()?;
                if self.playing && !self.cue_preview {
                    // Playing: back to the cue point and stop.
                    self.playing = false;
                    let c = self.cue;
                    self.jump(c);
                } else if !self.playing {
                    if (self.pos - self.cue).abs() > 2.0 {
                        // Paused elsewhere: this becomes the new cue point.
                        self.cue = self.quantized(self.pos);
                        let c = self.cue;
                        self.jump(c);
                    } else {
                        // At the cue point: preview while held.
                        self.cue_preview = true;
                        self.playing = true;
                    }
                }
            }
            DeckCmd::CueUp => {
                if self.cue_preview {
                    self.cue_preview = false;
                    self.playing = false;
                    let c = self.cue;
                    self.jump(c);
                }
            }
            DeckCmd::Seek(secs) => self.jump_secs(secs),
            DeckCmd::SetTempo(t) => {
                self.tempo = t.clamp(-0.99, 3.0);
                self.sync = false;
            }
            DeckCmd::SetBend(b) => self.bend = b.clamp(-0.9, 0.9),
            DeckCmd::SetSync(on) => self.sync = on && self.grid.is_some(),
            DeckCmd::SetQuantize(q) => self.quantize = q,
            DeckCmd::HotCue(i) if i < HOT_CUES => {
                self.track.as_ref()?;
                match self.hot_cues[i] {
                    Some(p) => self.jump(p),
                    None => self.hot_cues[i] = Some(self.quantized(self.pos)),
                }
            }
            DeckCmd::HotCueDelete(i) if i < HOT_CUES => self.hot_cues[i] = None,
            DeckCmd::HotCue(_) | DeckCmd::HotCueDelete(_) => {}
            DeckCmd::AutoLoop(beats) => self.auto_loop(beats),
            DeckCmd::LoopIn => {
                if self.track.is_some() {
                    self.loop_in = Some(self.quantized(self.pos));
                    self.loop_out = None;
                    self.loop_active = false;
                }
            }
            DeckCmd::LoopOut => {
                if let Some(a) = self.loop_in {
                    let mut b = self.quantized(self.pos);
                    if b <= a {
                        b = self.pos;
                    }
                    if b > a {
                        self.loop_out = Some(b);
                        self.loop_active = true;
                        self.jump(a);
                    }
                }
            }
            DeckCmd::LoopExit => self.loop_active = false,
            DeckCmd::Reloop => {
                if let (Some(a), Some(_)) = (self.loop_in, self.loop_len()) {
                    self.loop_active = true;
                    self.jump(a);
                }
            }
            DeckCmd::LoopHalve => {
                if let (Some(a), Some(len)) = (self.loop_in, self.loop_len()) {
                    let min = self.to_frames(self.beat_len() / 32.0);
                    if len / 2.0 >= min {
                        self.loop_out = Some(a + len / 2.0);
                        self.fold_into_loop();
                    }
                }
            }
            DeckCmd::LoopDouble => {
                if let (Some(a), Some(len)) = (self.loop_in, self.loop_len()) {
                    if len * 2.0 <= self.to_frames(self.beat_len() * 128.0) {
                        self.loop_out = Some(a + len * 2.0);
                    }
                }
            }
            DeckCmd::BeatJump(beats) => {
                if self.track.is_some() {
                    let delta = self.to_frames(beats * self.beat_len());
                    if self.loop_active {
                        if let (Some(a), Some(b)) = (self.loop_in, self.loop_out) {
                            self.loop_in = Some(a + delta);
                            self.loop_out = Some(b + delta);
                        }
                    }
                    let p = self.pos + delta;
                    self.jump(p);
                }
            }
            DeckCmd::ScratchTouch(on) => {
                if on && self.track.is_some() {
                    self.scratching = true;
                    self.scratch_target = self.pos;
                    self.scratch_vel = self.prev_v;
                } else {
                    self.scratching = false;
                }
            }
            DeckCmd::ScratchMove(secs) => {
                if self.scratching {
                    let t = self.scratch_target + self.to_frames(secs);
                    self.scratch_target = t.clamp(0.0, self.frames_len());
                }
            }
            DeckCmd::SetVolume(v) => self.volume = v.clamp(0.0, 1.0),
            DeckCmd::SetGainDb(db) => self.gain_db = db.clamp(-24.0, 12.0),
            DeckCmd::SetEq(band, k) => {
                if band < 3 {
                    self.eq_knobs[band] = k.clamp(-1.0, 1.0);
                }
            }
            DeckCmd::SetFilter(k) => self.filter = k.clamp(-1.0, 1.0),
            DeckCmd::SetPfl(on) => self.pfl = on,
            DeckCmd::SetXfAssign(x) => self.xf = x,
        }
        None
    }

    /// Render one block of interleaved stereo, after gain, EQ and filter but
    /// before the channel fader.
    pub fn render(&mut self, out: &mut [f32]) {
        let track = match &self.track {
            Some(t) => Arc::clone(t),
            None => {
                out.fill(0.0);
                return;
            }
        };
        let base = track.sample_rate as f64 / self.out_sr;
        let play_step = (1.0 + self.tempo) * (1.0 + self.bend) * base;
        let end = track.frames as f64;
        let chase = 1.0 / (SCRATCH_CHASE_SECS * self.out_sr);

        for frame in out.chunks_exact_mut(2) {
            let v = if self.scratching {
                let desired = (self.scratch_target - self.pos) * chase;
                self.scratch_vel += (desired - self.scratch_vel) * self.scratch_smooth;
                self.scratch_vel
            } else if self.playing {
                play_step
            } else {
                0.0
            };

            // Starting or stopping: crossfade with the previous state.
            if (v == 0.0) != (self.prev_v == 0.0) && self.xf_left == 0 {
                self.xf_pos = self.pos;
                self.xf_step = self.prev_v;
                self.xf_left = self.xf_len;
            }

            let (mut l, mut r) = if v != 0.0 { read(&track, self.pos) } else { (0.0, 0.0) };
            if self.xf_left > 0 {
                let g = self.xf_left as f32 / self.xf_len as f32;
                let (ol, or) =
                    if self.xf_step != 0.0 { read(&track, self.xf_pos) } else { (0.0, 0.0) };
                l = l * (1.0 - g) + ol * g;
                r = r * (1.0 - g) + or * g;
                self.xf_pos += self.xf_step;
                self.xf_left -= 1;
            }
            frame[0] = l;
            frame[1] = r;

            if v != 0.0 {
                let prev = self.pos;
                self.pos += v;
                if self.loop_active {
                    if let (Some(a), Some(b)) = (self.loop_in, self.loop_out) {
                        let wrapped = if v > 0.0 && prev < b && self.pos >= b {
                            Some(self.pos - (b - a))
                        } else if v < 0.0 && prev >= a && self.pos < a {
                            Some(self.pos + (b - a))
                        } else {
                            None
                        };
                        if let Some(p) = wrapped {
                            self.xf_pos = self.pos;
                            self.xf_step = v;
                            self.xf_left = self.xf_len;
                            self.pos = p;
                            if self.scratching {
                                self.scratch_target += p - (prev + v);
                            }
                        }
                    }
                }
                if self.pos >= end {
                    self.pos = end;
                    if !self.scratching {
                        self.playing = false;
                        self.cue_preview = false;
                    }
                } else if self.pos < 0.0 {
                    self.pos = 0.0;
                }
            }
            self.prev_v = v;
        }

        // Channel strip: gain, EQ, filter.
        let target_gain = db_to_gain(self.gain_db);
        let g0 = self.gain_now;
        let inv = 1.0 / (out.len() / 2).max(1) as f32;
        for (i, frame) in out.chunks_exact_mut(2).enumerate() {
            let g = g0 + (target_gain - g0) * (i + 1) as f32 * inv;
            frame[0] *= g;
            frame[1] *= g;
        }
        self.gain_now = target_gain;
        let eq = [
            eq_knob_gain(self.eq_knobs[0]),
            eq_knob_gain(self.eq_knobs[1]),
            eq_knob_gain(self.eq_knobs[2]),
        ];
        self.eq.process(out, eq);
        self.filt.process(out, self.filter);
    }

    pub fn publish(&self, s: &DeckStatus, peak: (f32, f32)) {
        let id = self.track.as_ref().map(|t| t.id).unwrap_or(0);
        s.track_id.store(id, Relaxed);
        let tsr = self.track_sr();
        s.duration.set(self.frames_len() / tsr);
        s.position.set(self.pos / tsr);
        s.playing.store(self.playing, Relaxed);
        s.tempo.set(self.tempo);
        let base = tsr / self.out_sr;
        s.rate.set(self.prev_v / base);
        s.sync.store(self.sync, Relaxed);
        s.quantize.store(self.quantize, Relaxed);
        s.cue.set(self.cue / tsr);
        for (slot, c) in s.hot_cues.iter().zip(self.hot_cues.iter()) {
            slot.set(c.map(|f| f / tsr).unwrap_or(f64::NAN));
        }
        s.loop_in.set(self.loop_in.map(|f| f / tsr).unwrap_or(f64::NAN));
        s.loop_out.set(self.loop_out.map(|f| f / tsr).unwrap_or(f64::NAN));
        s.loop_active.store(self.loop_active, Relaxed);
        s.bpm.set(self.grid.map(|g| g.bpm).unwrap_or(f64::NAN));
        s.first_beat.set(self.grid.map(|g| g.first_beat).unwrap_or(0.0));
        s.pfl.store(self.pfl, Relaxed);
        s.peak[0].raise(peak.0);
        s.peak[1].raise(peak.1);
    }
}

/// Read a stereo frame at a fractional position.
#[inline]
fn read(track: &Track, pos: f64) -> (f32, f32) {
    let i = pos.floor();
    let t = (pos - i) as f32;
    let i = i as isize;
    let a = track.frame(i - 1);
    let b = track.frame(i);
    let c = track.frame(i + 1);
    let d = track.frame(i + 2);
    (hermite(a.0, b.0, c.0, d.0, t), hermite(a.1, b.1, c.1, d.1, t))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48000.0;

    fn deck_with_track(secs: f64) -> Deck {
        let frames = (secs * SR) as usize;
        let samples: Vec<f32> = (0..frames * 2).map(|i| ((i / 2) as f32 * 0.001).sin()).collect();
        let mut d = Deck::new(SR, XfAssign::Thru);
        d.handle(DeckCmd::Load(Arc::new(Track::new(SR as u32, samples))));
        let id = d.track.as_ref().unwrap().id;
        d.handle(DeckCmd::SetBeatgrid {
            track_id: id,
            grid: Some(Beatgrid { bpm: 120.0, first_beat: 0.0 }),
            auto_cue: None,
        });
        d
    }

    fn run(d: &mut Deck, secs: f64) {
        let mut buf = vec![0.0f32; 512];
        let blocks = (secs * SR / 256.0).round() as usize;
        for _ in 0..blocks {
            d.render(&mut buf);
        }
    }

    #[test]
    fn plays_at_tempo() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::SetTempo(0.5));
        d.handle(DeckCmd::Play);
        run(&mut d, 1.0);
        assert!((d.pos_secs() - 1.5).abs() < 0.01, "{}", d.pos_secs());
    }

    #[test]
    fn auto_loop_wraps() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(1.1));
        d.handle(DeckCmd::AutoLoop(1.0)); // 0.5 s loop from 1.0
        d.handle(DeckCmd::Play);
        run(&mut d, 2.0);
        let p = d.pos_secs();
        assert!((1.0..1.5).contains(&p), "{p}");
    }

    #[test]
    fn cue_standard_behaviour() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(2.0));
        d.handle(DeckCmd::CueDown); // sets cue at 2.0 (on a beat)
        d.handle(DeckCmd::CueUp);
        assert!((d.cue / SR - 2.0).abs() < 1e-6);
        d.handle(DeckCmd::CueDown); // preview
        assert!(d.playing);
        run(&mut d, 0.5);
        d.handle(DeckCmd::CueUp); // back to cue, paused
        assert!(!d.playing);
        assert!((d.pos_secs() - 2.0).abs() < 1e-6);
    }

    #[test]
    fn hot_cue_is_quantised() {
        let mut d = deck_with_track(10.0);
        d.handle(DeckCmd::Seek(3.1));
        d.handle(DeckCmd::HotCue(0));
        assert!((d.hot_cues[0].unwrap() / SR - 3.0).abs() < 1e-9);
        d.handle(DeckCmd::Seek(6.0));
        d.handle(DeckCmd::HotCue(0));
        assert!((d.pos_secs() - 3.0).abs() < 1e-9);
    }

    #[test]
    fn stops_at_end() {
        let mut d = deck_with_track(1.0);
        d.handle(DeckCmd::Seek(0.9));
        d.handle(DeckCmd::Play);
        run(&mut d, 0.5);
        assert!(!d.playing);
    }
}
