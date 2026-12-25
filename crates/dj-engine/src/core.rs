//! The mixer that runs inside the audio callback: decks → channel faders →
//! crossfader → master (limiter) and the headphone cue bus.

use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::Arc;

use crate::announce::{Announcer, Over};
use crate::color::{roll_size, Color, ColorFx};
use crate::command::{Command, CrossfaderCurve, DeckCmd, MixerCmd, Routing, XfAssign};
use crate::deck::{Deck, TimecodeFeed};
use crate::dsp::Limiter;
use crate::fx::{Beat, FxKind, FxRack};
use crate::sampler::{Sampler, Tempo};
use crate::status::Shared;
use crate::stems::Stems;
use crate::timecode::TimecodeMode;
use crate::track::Track;
use crate::MAX_DECKS;

/// What the audio thread lets go of, freed on another thread.
pub(crate) enum Garbage {
    Track(#[allow(dead_code)] Arc<Track>),
    Stems(#[allow(dead_code)] Arc<Stems>),
    Grid(#[allow(dead_code)] Box<crate::track::Beatgrid>),
    Censor(#[allow(dead_code)] Arc<crate::command::Censor>),
    Scratch(#[allow(dead_code)] Box<crate::scratch::ScratchRun>),
}

/// Internal processing block, in frames.
pub(crate) const BLOCK: usize = 256;

/// The sandbox: the audience goes on hearing the deck that was playing,
/// as it was, while a stand-in takes its place and everything else is
/// heard in the headphones only.
struct Sandbox {
    deck: usize,
    /// The deck's fader and crossfader gain when it began.
    gain: f32,
}

pub(crate) struct Core {
    cmds: rtrb::Consumer<Command>,
    garbage: rtrb::Producer<Garbage>,
    decks: Vec<Deck>,
    deck_bufs: Vec<Vec<f32>>,
    deck_gain: Vec<f32>,
    master: Vec<f32>,
    phones: Vec<f32>,
    crossfader: f32,
    curve: CrossfaderCurve,
    master_vol: f32,
    master_vol_now: f32,
    phones_vol: f32,
    phones_mix: f32,
    routing: Routing,
    limiter: Limiter,
    sampler: Sampler,
    sampler_buf: Vec<f32>,
    announcer: Announcer,
    /// What is said in the hall, on its own: an external mixer has no
    /// master of ours to hear it in.
    say_buf: Vec<f32>,
    /// Room for it there, over deck A.
    say_limiter: Limiter,
    master_fx: FxRack,
    mix_fx: Option<ColorFx>,
    /// Each deck's Mix FX, after its fader and crossfader.
    mix_units: Vec<Color>,
    /// The master effects' beat: from the deck heard most, or running on
    /// at the last tempo when no deck plays.
    mfx_secs: f64,
    mfx_pos: f64,
    /// Where the master goes while recording.
    rec: Option<rtrb::Producer<f32>>,
    cast: Option<rtrb::Producer<f32>>,
    vid: Option<rtrb::Producer<f32>>,
    rec_phones: bool,
    capture: Option<Capture>,
    sr: f64,
    channels: usize,
    shared: Arc<Shared>,
    peaks: Vec<(f32, f32)>,
    sandbox: Option<Sandbox>,
    /// A spare deck, made ready off the audio thread: the stand-in while the
    /// sandbox is on — and meanwhile it holds the deck the audience hears.
    shadow: Box<Deck>,
    shadow_buf: Vec<f32>,
    /// The mix while the sandbox plays: for the headphones.
    rehearsal: Vec<f32>,
    /// The hall in one ear, the rehearsal in the other; and how far the
    /// headphones have got there, 0…1.
    split: bool,
    split_now: f32,
}

/// The headphones take this long to go from both ears alike to one each.
const SPLIT_SECS: f64 = 0.01;

/// Channel fader position (0 … 1) to gain.
fn fader_gain(v: f32) -> f32 {
    v * v
}

/// `dst += src * g`, with `g` ramping from `g0` to `g1` across the block.
fn mix_ramped(dst: &mut [f32], src: &[f32], g0: f32, g1: f32) {
    let frames = dst.len() / 2;
    if g0 == 0.0 && g1 == 0.0 {
        return;
    }
    let inv = 1.0 / frames.max(1) as f32;
    for (i, (d, s)) in dst.chunks_exact_mut(2).zip(src.chunks_exact(2)).enumerate() {
        let g = g0 + (g1 - g0) * (i + 1) as f32 * inv;
        d[0] += s[0] * g;
        d[1] += s[1] * g;
    }
}

/// `buf *= g`, with `g` ramping from `g0` to `g1` across the block.
fn ramp(buf: &mut [f32], g0: f32, g1: f32) {
    let inv = 1.0 / (buf.len() / 2).max(1) as f32;
    for (i, f) in buf.chunks_exact_mut(2).enumerate() {
        let g = g0 + (g1 - g0) * (i + 1) as f32 * inv;
        f[0] *= g;
        f[1] *= g;
    }
}

impl Core {
    pub fn new(
        cmds: rtrb::Consumer<Command>,
        garbage: rtrb::Producer<Garbage>,
        shared: Arc<Shared>,
    ) -> Self {
        let sr = 48000.0;
        let decks = (0..MAX_DECKS)
            .map(|i| Deck::new(sr, if i % 2 == 0 { XfAssign::Left } else { XfAssign::Right }))
            .collect();
        Core {
            cmds,
            garbage,
            decks,
            deck_bufs: vec![vec![0.0; BLOCK * 2]; MAX_DECKS],
            deck_gain: vec![1.0; MAX_DECKS],
            master: vec![0.0; BLOCK * 2],
            phones: vec![0.0; BLOCK * 2],
            crossfader: 0.0,
            curve: CrossfaderCurve::default(),
            master_vol: 0.8,
            master_vol_now: 0.8,
            phones_vol: 0.8,
            phones_mix: 0.0,
            routing: Routing::default(),
            limiter: Limiter::new(sr),
            sampler: Sampler::new(sr),
            sampler_buf: vec![0.0; BLOCK * 2],
            announcer: Announcer::new(sr),
            say_buf: vec![0.0; BLOCK * 2],
            say_limiter: Limiter::new(sr),
            master_fx: FxRack::new(sr),
            mix_fx: None,
            mix_units: (0..MAX_DECKS).map(|_| Color::new(sr)).collect(),
            mfx_secs: 0.5,
            mfx_pos: 0.0,
            rec: None,
            cast: None,
            vid: None,
            rec_phones: false,
            capture: None,
            sr,
            channels: 2,
            shared,
            peaks: vec![(0.0, 0.0); MAX_DECKS],
            sandbox: None,
            shadow: Box::new(Deck::new(sr, XfAssign::Thru)),
            shadow_buf: vec![0.0; BLOCK * 2],
            rehearsal: vec![0.0; BLOCK * 2],
            split: false,
            split_now: 0.0,
        }
    }

    /// Called (off the audio thread) whenever a new stream is opened.
    pub fn set_format(&mut self, sr: f64, channels: usize) {
        self.sr = sr;
        self.channels = channels.max(1);
        for d in &mut self.decks {
            d.set_sample_rate(sr);
        }
        self.limiter.set_sample_rate(sr);
        self.sampler.set_sample_rate(sr);
        self.announcer.set_sample_rate(sr);
        self.say_limiter.set_sample_rate(sr);
        self.master_fx.set_sample_rate(sr);
        for u in &mut self.mix_units {
            u.set_sample_rate(sr);
        }
        // A recording cannot change rate half way: end it (its writer
        // notices and closes the file).
        self.rec = None;
        // The stream and the video take up a new tap at the new rate.
        self.cast = None;
        self.vid = None;
        // Nor the sandbox.
        self.sandbox_end();
        self.split_now = 0.0;
        self.sweep_stems();
        self.shadow.set_sample_rate(sr);
    }

    pub fn set_routing(&mut self, r: Routing) {
        self.routing = r;
    }

    /// Fill an interleaved buffer with `self.channels` channels.
    pub fn process(&mut self, out: &mut [f32]) {
        self.drain_commands();
        let ch = self.channels;
        let frames = out.len() / ch;
        let mut done = 0;
        while done < frames {
            let n = (frames - done).min(BLOCK);
            self.render_block(n);
            self.route(&mut out[done * ch..(done + n) * ch], n);
            done += n;
        }
        self.publish();
    }

    fn dispose(&mut self, t: Arc<Track>) {
        // If the queue is somehow full we have no choice but to free here.
        let _ = self.garbage.push(Garbage::Track(t));
    }

    /// Parts the decks let go of, out to be freed.
    fn sweep_stems(&mut self) {
        for d in self.decks.iter_mut().chain(std::iter::once(&mut *self.shadow)) {
            if let Some(s) = d.take_stems_out() {
                let _ = self.garbage.push(Garbage::Stems(s));
            }
            if let Some(c) = d.take_censor_out() {
                let _ = self.garbage.push(Garbage::Censor(c));
            }
        }
    }

    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmds.pop() {
            match cmd {
                Command::Deck(i, DeckCmd::SetBeatgrid { track_id, grid, auto_cue }) if i < self.decks.len() => {
                    self.decks[i].set_beatgrid(track_id, grid.as_deref().copied(), auto_cue);
                    if let Some(b) = grid {
                        let _ = self.garbage.push(Garbage::Grid(b));
                    }
                }
                Command::Deck(i, DeckCmd::ScratchPlay(run)) if i < self.decks.len() => {
                    self.decks[i].scratch_play(&run);
                    let _ = self.garbage.push(Garbage::Scratch(run));
                }
                Command::CloneDeck { from, to } => self.clone_deck(from, to),
                Command::Deck(i, c) if i < self.decks.len() => {
                    let engage_sync = matches!(c, DeckCmd::SetSync(true));
                    let starts = matches!(c, DeckCmd::Play | DeckCmd::TogglePlay | DeckCmd::CueDown);
                    let was_playing = self.decks[i].playing;
                    // Keeping the beat: a hand or a nudge let go of.
                    let d = &self.decks[i];
                    let nudged = matches!(c, DeckCmd::SetBend(b) if b == 0.0) && d.bent();
                    let released = matches!(c, DeckCmd::ScratchTouch(false)) && d.holding_beat();
                    let in_phase = d.beat_hold && d.sync && (nudged || released);
                    let together = match c {
                        DeckCmd::SetTempo(t) if d.beat_hold && d.sync => self.move_together(i, t),
                        _ => false,
                    };
                    if !together {
                        if let Some(old) = self.decks[i].handle(c) {
                            self.dispose(old);
                        }
                    }
                    if in_phase && self.decks[i].playing {
                        self.sync_deck(i, true);
                    }
                    let started = starts && !was_playing && self.decks[i].playing;
                    if self.decks[i].sync && (engage_sync || started) {
                        self.sync_deck(i, true);
                    }
                }
                Command::Deck(..) => {}
                Command::Mixer(m) => self.handle_mixer(m),
                // (A tap stopped, replaced or run out is never the last owner
                // of its buffer: `RecordTap` sees to it.)
                Command::Record(p) => self.rec = p,
                Command::Broadcast(p) => self.cast = p,
                Command::VideoTap(p) => self.vid = p,
                Command::Announce(c) => {
                    let garbage = &mut self.garbage;
                    self.announcer.handle(c, &mut |t| {
                        let _ = garbage.push(Garbage::Track(t));
                    });
                }
                Command::Capture(c) => self.capture = c.map(|(tx, beats)| Capture { tx, beats, left: None }),
                Command::Sampler(c) => {
                    let tempo = self.sampler_tempo();
                    let garbage = &mut self.garbage;
                    self.sampler.handle(c, tempo, &mut |t| {
                        let _ = garbage.push(Garbage::Track(t));
                    });
                }
            }
            // After each command, not once at the end: a deck has room for
            // one of each on the way out, so a second command for it in the
            // same block (or the sandbox ending before one) would free the
            // first right here, in the audio callback.
            self.sweep_stems();
        }
    }

    fn handle_mixer(&mut self, m: MixerCmd) {
        match m {
            MixerCmd::Crossfader(x) => self.crossfader = x.clamp(-1.0, 1.0),
            MixerCmd::CrossfaderCurve(c) => self.curve = c,
            MixerCmd::MasterVolume(v) => self.master_vol = v.clamp(0.0, 1.5),
            MixerCmd::RecordHeadphones(on) => self.rec_phones = on,
            MixerCmd::HeadphoneVolume(v) => self.phones_vol = v.clamp(0.0, 1.5),
            MixerCmd::HeadphoneMix(v) => self.phones_mix = v.clamp(0.0, 1.0),
            MixerCmd::Routing(r) => self.routing = r,
            MixerCmd::MasterFx { slot, kind } if !kind.is_some_and(FxKind::transport) => self.master_fx.set_kind(slot, kind),
            MixerCmd::MasterFxOn { slot, on } => {
                if let Some(s) = self.master_fx.slots.get_mut(slot) {
                    s.on = on;
                }
            }
            MixerCmd::MasterFxParam { slot, index, value } => self.master_fx.set_param(slot, index, value),
            MixerCmd::MasterFx { .. } => {}
            MixerCmd::MixFx(kind) => {
                self.mix_fx = kind;
                if let Some(k) = kind {
                    for u in &mut self.mix_units {
                        u.set_kind(k);
                    }
                }
            }
            MixerCmd::Sandbox(true) => self.sandbox_start(),
            MixerCmd::Sandbox(false) => self.sandbox_end(),
            MixerCmd::SandboxSplit(on) => self.split = on,
        }
    }

    /// The deck the sandbox can copy: the one deck playing, heard, with
    /// nothing on it or on the master a copy could not carry on.
    fn sandbox_deck(&self) -> Option<usize> {
        let phones_out = match self.routing {
            Routing::MasterHeadphones => self.channels >= 4,
            Routing::SplitMono => true,
            _ => false,
        };
        let mut playing = (0..self.decks.len()).filter(|&i| self.decks[i].playing);
        let (Some(i), None) = (playing.next(), playing.next()) else { return None };
        let d = &self.decks[i];
        let away = match d.xf {
            XfAssign::Thru => 0.0,
            XfAssign::Left => self.crossfader.max(0.0),
            XfAssign::Right => (-self.crossfader).max(0.0),
        };
        let mix_fx = (self.mix_fx.is_some() && away > 0.0) || self.mix_units[i].busy();
        let sampler = self.shared.sampler_playing.load(std::sync::atomic::Ordering::Relaxed) != 0;
        let ok = phones_out
            && d.sandbox_ready()
            && self.deck_gain[i] > 0.0
            && !mix_fx
            && !sampler
            && self.master_fx.on_bits() == 0;
        ok.then_some(i)
    }

    fn sandbox_start(&mut self) {
        if self.sandbox.is_some() {
            return;
        }
        let Some(i) = self.sandbox_deck() else { return };
        let old = self.shadow.stand_in_for(&mut self.decks[i]);
        std::mem::swap(&mut self.decks[i], &mut *self.shadow);
        if let Some(t) = old {
            self.dispose(t);
        }
        self.sandbox = Some(Sandbox { deck: i, gain: self.deck_gain[i] });
    }

    fn sandbox_end(&mut self) {
        let Some(sb) = self.sandbox.take() else { return };
        let i = sb.deck;
        std::mem::swap(&mut self.decks[i], &mut *self.shadow);
        self.decks[i].take_back_from(&mut self.shadow);
        if let Some(t) = self.shadow.drop_copy() {
            self.dispose(t);
        }
        // From the gain the audience heard it at.
        self.deck_gain[i] = sb.gain;
    }

    /// The deck that deck `i` follows when synced: preferably a playing deck
    /// that is not itself following.
    fn leader_for(&self, i: usize) -> Option<usize> {
        let candidates = || {
            self.decks
                .iter()
                .enumerate()
                .filter(move |(j, d)| *j != i && d.grid.is_some())
        };
        candidates()
            .find(|(_, d)| d.playing && !d.sync)
            .or_else(|| candidates().find(|(_, d)| d.playing))
            .or_else(|| candidates().find(|(_, d)| !d.sync))
            .map(|(j, _)| j)
    }

    /// Tempo ratio between follower and leader beats: 1, 2 or ½, whichever
    /// needs the smallest pitch change (so 87 and 174 BPM sync naturally).
    fn multiplier(follower_bpm: f64, leader_bpm: f64) -> f64 {
        [1.0, 2.0, 0.5]
            .into_iter()
            .min_by(|a, b| {
                let da = (leader_bpm * a / follower_bpm).ln().abs();
                let db = (leader_bpm * b / follower_bpm).ln().abs();
                da.total_cmp(&db)
            })
            .unwrap_or(1.0)
    }

    /// Match deck `i`'s tempo to its leader, and optionally its beat phase.
    fn sync_deck(&mut self, i: usize, align: bool) {
        let Some(l) = self.leader_for(i) else { return };
        // On a floating grid the tempo of the moment: kept matched block by
        // block, so the beats stay together as either track's tempo moves.
        let (Some(lbpm), Some(fbpm), Some(fg)) = (self.decks[l].effective_bpm(), self.decks[i].local_bpm(), self.decks[i].grid) else {
            return;
        };
        let m = Self::multiplier(fbpm, lbpm);
        self.decks[i].tempo = lbpm * m / fbpm - 1.0;
        if align && self.decks[l].playing {
            let (Some(lb), Some(fb)) = (self.decks[l].beat(), self.decks[i].beat()) else { return };
            let d = lb * m - fb;
            let len = fg.beat_len_at(self.decks[i].pos_secs());
            self.decks[i].shift_secs((d - d.round()) * len);
        }
    }

    /// A new tempo on synced deck `i`, keeping it synced: its leader moves
    /// to match. `false`: that cannot be done, nothing was touched.
    fn move_together(&mut self, i: usize, t: f64) -> bool {
        let Some(l) = self.leader_for(i) else { return false };
        let (leader, deck) = (&self.decks[l], &self.decks[i]);
        if leader.sync || leader.on_timecode() || deck.on_timecode() {
            return false;
        }
        let (Some(lbpm), Some(local), Some(fbpm)) = (leader.effective_bpm(), leader.local_bpm(), deck.local_bpm()) else {
            return false;
        };
        let m = Self::multiplier(fbpm, lbpm);
        let bpm = fbpm * (1.0 + t) / m;
        let tempo = bpm / local - 1.0;
        // Out of reach, or so far that the decks would pair up otherwise.
        if !(-0.5..=1.0).contains(&tempo) || Self::multiplier(fbpm, bpm) != m {
            return false;
        }
        self.decks[l].tempo = tempo;
        self.decks[i].tempo = t;
        true
    }

    /// Put deck `from`'s track on deck `to`: same place, same tempo, in sync.
    fn clone_deck(&mut self, from: usize, to: usize) {
        if from == to || from.max(to) >= self.decks.len() || !self.decks[from].has_track() {
            return;
        }
        let (a, b) = self.decks.split_at_mut(from.max(to));
        let (o, d) = if from < to { (&a[from], &mut b[0]) } else { (&b[0], &mut a[to]) };
        if let Some(old) = d.copy_of(o) {
            self.dispose(old);
        }
        // With a third deck playing, sync might follow that one, at another
        // tempo: then the copy keeps the tempo and does without.
        let tempo = self.decks[to].tempo;
        if self.decks[to].sync {
            self.sync_deck(to, false);
            if (self.decks[to].tempo - tempo).abs() > 1e-6 {
                self.decks[to].sync = false;
            }
            self.decks[to].tempo = tempo;
        }
    }

    /// The beat loop samples follow: that of the playing deck heard loudest.
    fn sampler_tempo(&self) -> Option<Tempo> {
        self.decks
            .iter()
            .zip(&self.deck_gain)
            .filter_map(|(d, &g)| d.beat_clock().map(|c| (g, c, d.speed())))
            .max_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, (beat, per_sec), speed)| Tempo { beat, step: per_sec / self.sr, speed })
    }

    fn render_block(&mut self, n: usize) {
        for (deck, s) in self.decks.iter_mut().zip(&self.shared.decks) {
            let speed = s.timecode.get();
            let feed = (!speed.is_nan()).then(|| {
                // (The count first: a drop seen comes with its place.)
                let drops = s.timecode_drops.load(Acquire);
                let pos = s.timecode_pos.get();
                let mode = TimecodeMode::from_u8(s.timecode_mode.load(Relaxed));
                TimecodeFeed { speed, pos: (!pos.is_nan()).then_some(pos), drops, mode }
            });
            deck.set_timecode(feed, n as f64 / self.sr);
        }
        for i in 0..self.decks.len() {
            if self.decks[i].sync {
                self.sync_deck(i, false);
            }
        }
        let tempo = self.sampler_tempo();
        // The mixer's beat (master and Mix FX): from the deck heard most, or
        // running on at the last tempo when no deck plays.
        if let Some(t) = tempo {
            self.mfx_secs = (1.0 / (t.step * self.sr)).clamp(0.2, 2.0);
            self.mfx_pos = t.beat;
        }
        let step = 1.0 / (self.mfx_secs * self.sr);
        let beat = Beat { secs: self.mfx_secs, pos: self.mfx_pos, step };
        self.mfx_pos += step * n as f64;

        let (xl, xr) = self.curve.gains(self.crossfader);
        let master = &mut self.master[..n * 2];
        let phones = &mut self.phones[..n * 2];
        master.fill(0.0);
        phones.fill(0.0);
        let mut any_pfl = false;

        // The sampler, first: it may play through a deck.
        let garbage = &mut self.garbage;
        let sampled = &mut self.sampler_buf[..n * 2];
        let sampler_on = self.sampler.render(sampled, phones, tempo, &mut |t| {
            let _ = garbage.push(Garbage::Track(t));
        });
        any_pfl |= self.sampler.pfl;
        let route = self.sampler.route.filter(|&d| d < self.decks.len());
        // With an external mixer each deck goes out as it is: the deck
        // buffers must stay untouched by the fader stage.
        let external = self.routing == Routing::ExternalMixer;

        // Something said in the hall: the music heard there makes way. In
        // `Voice` every track that can loses its voice; if anything heard
        // cannot (a track not split, the sampler), all of it is quieter too.
        // (The voices stay out then: a sample played in passing must not
        // bring them back.) A deck in the headphones alone goes on as it is.
        let gain_of = |d: &Deck| {
            fader_gain(d.volume)
                * match d.xf {
                    XfAssign::Thru => 1.0,
                    XfAssign::Left => xl,
                    XfAssign::Right => xr,
                }
        };
        let in_hall: [bool; MAX_DECKS] = std::array::from_fn(|i| external || self.deck_gain[i] > 0.0 || gain_of(&self.decks[i]) > 0.0);
        let hall = self.announcer.over_in_hall();
        let voice = hall == Some(Over::Voice);
        let apart = match self.sandbox {
            Some(_) => self.shadow.voice_apart(),
            None => {
                let sampled = sampler_on && self.sampler.volume > 0.0 && route.is_none_or(|d| in_hall[d]);
                !sampled && self.decks.iter().zip(in_hall).all(|(d, heard)| !heard || !d.sounding() || d.voice_apart())
            }
        };
        for (d, heard) in self.decks.iter_mut().zip(in_hall) {
            d.set_hush(voice && heard && self.sandbox.is_none());
        }
        self.shadow.set_hush(voice && self.sandbox.is_some());
        let (d0, d1) = self.announcer.duck(hall == Some(Over::Duck) || (voice && !apart), n);

        for (i, deck) in self.decks.iter_mut().enumerate() {
            let buf = &mut self.deck_bufs[i][..n * 2];
            // Mix FX: the further the crossfader is from the deck's side,
            // the more of it.
            let away = match deck.xf {
                _ if external => None,
                XfAssign::Thru => None,
                XfAssign::Left => Some(self.crossfader.max(0.0)),
                XfAssign::Right => Some((-self.crossfader).max(0.0)),
            };
            let a = away.unwrap_or(0.0);
            match self.mix_fx {
                Some(ColorFx::Roll) => deck.set_mix_transport(roll_size(a), 0.0),
                Some(ColorFx::Pitch) => deck.set_mix_transport(None, -12.0 * a as f64),
                _ => deck.set_mix_transport(None, 0.0),
            }
            deck.set_reference(tempo.map(|t| (t.beat, t.step)));
            deck.render_with(buf, (route == Some(i)).then_some(&*sampled));
            let (mut pl, mut pr) = self.peaks[i];
            for f in buf.chunks_exact(2) {
                pl = pl.max(f[0].abs());
                pr = pr.max(f[1].abs());
            }
            self.peaks[i] = (pl, pr);

            let g = gain_of(deck);
            if deck.pfl {
                any_pfl = true;
                mix_ramped(phones, buf, 1.0, 1.0);
            }
            // Sound Mix FX go after the fader, so echoes ring on after the
            // deck is faded out.
            let unit = &mut self.mix_units[i];
            match away {
                Some(a) if self.mix_fx.is_some() || unit.busy() => {
                    let a = if self.mix_fx.is_some() { a } else { 0.0 };
                    let g0 = self.deck_gain[i];
                    let inv = 1.0 / n.max(1) as f32;
                    for (k, f) in buf.chunks_exact_mut(2).enumerate() {
                        let gk = g0 + (g - g0) * (k + 1) as f32 * inv;
                        f[0] *= gk;
                        f[1] *= gk;
                    }
                    unit.process(buf, a, beat);
                    mix_ramped(master, buf, 1.0, 1.0);
                }
                _ => mix_ramped(master, buf, self.deck_gain[i], g),
            }
            self.deck_gain[i] = g;
        }

        // Otherwise the sampler joins after the crossfader.
        if sampler_on && route.is_none() {
            for (m, s) in master.iter_mut().zip(sampled.iter()) {
                *m += s;
            }
        }

        // The sandbox: the mix (master effects and all) is a rehearsal for
        // the headphones; the audience hears the deck as it was, at the gain
        // it had.
        let rehearsing = self.sandbox.is_some();
        if let Some(sb) = &self.sandbox {
            let rehearsal = &mut self.rehearsal[..n * 2];
            rehearsal.copy_from_slice(master);
            self.master_fx.process(rehearsal, beat);
            let heard = &mut self.shadow_buf[..n * 2];
            self.shadow.render_with(heard, None);
            master.fill(0.0);
            mix_ramped(master, heard, sb.gain, sb.gain);
        } else {
            // Master effects, on everything that goes out.
            self.master_fx.process(master, beat);
        }

        // An announcement, after the effects: the music is quieter under
        // it, itself it is not.
        if d0 < 1.0 || d1 < 1.0 {
            ramp(master, d0, d1);
            if external {
                // They go out as they are.
                for b in &mut self.deck_bufs {
                    ramp(&mut b[..n * 2], d0, d1);
                }
                ramp(sampled, d0, d1);
            }
        }
        let say = &mut self.say_buf[..n * 2];
        say.fill(0.0);
        let garbage = &mut self.garbage;
        let (said, said_in_phones) = self.announcer.render(say, phones, &mut |t| {
            let _ = garbage.push(Garbage::Track(t));
        });
        any_pfl |= said_in_phones;
        if said {
            mix_ramped(master, say, 1.0, 1.0);
        }
        if external {
            // Deck A's outputs also carry a sampler of its own and what is
            // said: over loud music that would clip, so the sum is held down
            // meanwhile. (Else they go out as they are.)
            let pair = &mut self.deck_bufs[0][..n * 2];
            if sampler_on && route.is_none() {
                mix_ramped(pair, sampled, 1.0, 1.0);
            }
            if said {
                mix_ramped(pair, say, 1.0, 1.0);
                self.say_limiter.process(pair);
            } else {
                self.say_limiter.let_go(pair);
            }
        }

        // A loop sample taken from the master: from the next beat (now, if
        // nothing plays), before the master volume.
        if let Some(c) = &mut self.capture {
            let mut from = 0;
            if c.left.is_none() {
                let wait = if tempo.is_some() { ((beat.pos.ceil() - beat.pos) / step).round() as usize } else { 0 };
                if wait < n {
                    from = wait;
                    c.left = Some((c.beats * beat.secs * self.sr).round() as usize);
                }
            }
            if let Some(left) = c.left {
                let k = left.min(n - from);
                let ok = match c.tx.write_chunk_uninit(k * 2) {
                    Ok(chunk) => {
                        chunk.fill_from_iter(master[from * 2..(from + k) * 2].iter().copied());
                        true
                    }
                    Err(_) => false,
                };
                c.left = Some(left - k);
                if !ok || left == k {
                    // Done (or the reader fell behind): letting go ends it.
                    self.capture = None;
                }
            }
        }

        // Master volume and limiter.
        let mv0 = self.master_vol_now;
        let mv1 = self.master_vol;
        let inv = 1.0 / n.max(1) as f32;
        for (k, f) in master.chunks_exact_mut(2).enumerate() {
            let g = mv0 + (mv1 - mv0) * (k + 1) as f32 * inv;
            f[0] *= g;
            f[1] *= g;
        }
        self.master_vol_now = mv1;
        self.limiter.process(master);

        // Headphones: cue bus blended with master (in the sandbox, with the
        // rehearsal).
        if rehearsing {
            for s in &mut self.rehearsal[..n * 2] {
                *s *= mv1;
            }
        }
        let heard: &[f32] = if rehearsing { &self.rehearsal[..n * 2] } else { master };
        if !any_pfl {
            phones.copy_from_slice(heard);
        }
        let mix = self.phones_mix;
        let vol = self.phones_vol;
        for (h, m) in phones.chunks_exact_mut(2).zip(heard.chunks_exact(2)) {
            h[0] = ((h[0] * (1.0 - mix) + m[0] * mix) * vol).clamp(-1.0, 1.0);
            h[1] = ((h[1] * (1.0 - mix) + m[1] * mix) * vol).clamp(-1.0, 1.0);
        }
        // The sandbox in different ears: the hall on the left, what the
        // headphones have now on the right. (A split cable has one channel
        // for them: there they stay as they are.)
        if self.routing != Routing::MasterHeadphones {
            self.split_now = 0.0;
        } else if self.split_now > 0.0 || (self.split && rehearsing) {
            let to = if self.split && rehearsing { 1.0 } else { 0.0 };
            let step = (1.0 / (SPLIT_SECS * self.sr)) as f32;
            for (h, m) in phones.chunks_exact_mut(2).zip(master.chunks_exact(2)) {
                self.split_now += (to - self.split_now).clamp(-step, step);
                let s = self.split_now;
                let hall = 0.5 * (m[0] + m[1]) * vol;
                let own = 0.5 * (h[0] + h[1]);
                h[0] = (h[0] * (1.0 - s) + hall * s).clamp(-1.0, 1.0);
                h[1] = h[1] * (1.0 - s) + own * s;
            }
        }

        if let Some(p) = &mut self.rec {
            let src = if self.rec_phones { &*phones } else { &*master };
            match p.write_chunk_uninit(src.len()) {
                Ok(chunk) => {
                    chunk.fill_from_iter(src.iter().copied());
                }
                Err(_) => {
                    self.shared.record_dropped.fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
                }
            }
        }
        // The stream and the video have what the audience hears; if a reader
        // falls behind, it loses this block, not the sound.
        for p in [&mut self.cast, &mut self.vid].into_iter().flatten() {
            if let Ok(chunk) = p.write_chunk_uninit(master.len()) {
                chunk.fill_from_iter(master.iter().copied());
            }
        }
    }

    fn route(&self, dst: &mut [f32], n: usize) {
        let ch = self.channels;
        dst.fill(0.0);
        let master = &self.master[..n * 2];
        let phones = &self.phones[..n * 2];
        for (f, o) in dst.chunks_exact_mut(ch).enumerate() {
            let (ml, mr) = (master[f * 2], master[f * 2 + 1]);
            let (hl, hr) = (phones[f * 2], phones[f * 2 + 1]);
            if ch == 1 {
                o[0] = 0.5 * (ml + mr);
                continue;
            }
            match self.routing {
                Routing::Master => {
                    o[0] = ml;
                    o[1] = mr;
                }
                Routing::MasterHeadphones => {
                    o[0] = ml;
                    o[1] = mr;
                    if ch >= 4 {
                        o[2] = hl;
                        o[3] = hr;
                    }
                }
                Routing::SplitMono => {
                    o[0] = 0.5 * (ml + mr);
                    o[1] = 0.5 * (hl + hr);
                }
                Routing::ExternalMixer => {
                    // Deck A (with a sampler of its own and what is said, see
                    // `render_block`) on 1-2, deck B on 3-4, C on 5-6, D on
                    // 7-8, as far as the card has outputs.
                    for (d, pair) in o.chunks_exact_mut(2).enumerate().take(self.decks.len()) {
                        let b = &self.deck_bufs[d];
                        pair[0] = b[f * 2].clamp(-1.0, 1.0);
                        pair[1] = b[f * 2 + 1].clamp(-1.0, 1.0);
                    }
                }
            }
        }
        let s = &self.shared;
        for f in master.chunks_exact(2) {
            s.master_peak[0].raise(f[0]);
            s.master_peak[1].raise(f[1]);
        }
        if matches!(self.routing, Routing::MasterHeadphones | Routing::SplitMono) {
            for f in phones.chunks_exact(2) {
                s.headphone_peak[0].raise(f[0]);
                s.headphone_peak[1].raise(f[1]);
            }
        }
    }

    fn publish(&mut self) {
        for (i, deck) in self.decks.iter().enumerate() {
            deck.publish(&self.shared.decks[i], self.peaks[i]);
            self.shared.decks[i].out_gain.store(self.deck_gain[i].to_bits(), std::sync::atomic::Ordering::Relaxed);
            self.peaks[i] = (0.0, 0.0);
        }
        self.shared.master_fx_on.store(self.master_fx.on_bits(), std::sync::atomic::Ordering::Relaxed);
        let sandbox = self.sandbox.as_ref();
        self.shared.sandbox_deck.store(sandbox.map_or(-1, |s| s.deck as i32), std::sync::atomic::Ordering::Relaxed);
        self.shared.sandbox_pos.set(if sandbox.is_some() { self.shadow.pos_secs() } else { f64::NAN });
        if let Some(s) = sandbox {
            self.shared.sandbox_tempo.set(self.shadow.tempo);
            self.shared.sandbox_gain.store(s.gain.to_bits(), std::sync::atomic::Ordering::Relaxed);
        }
        self.shared.recording.store(self.rec.is_some(), std::sync::atomic::Ordering::Relaxed);
        self.sampler.publish(&self.shared);
        self.announcer.publish(&self.shared);
        self.shared.limiter_gain.fetch_min(
            self.limiter.min_gain.to_bits(),
            std::sync::atomic::Ordering::Relaxed,
        );
        self.limiter.min_gain = 1.0;
    }
}

/// A loop sample being taken from the master.
struct Capture {
    tx: rtrb::Producer<f32>,
    beats: f64,
    /// Frames still to copy, once started.
    left: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::announce::AnnounceCmd;
    use crate::sampler::{PadSettings, SamplerCmd};
    use crate::track::Beatgrid;

    fn core() -> (Core, rtrb::Producer<Command>, rtrb::Consumer<Garbage>) {
        let (tx, rx) = rtrb::RingBuffer::new(256);
        let (gtx, grx) = rtrb::RingBuffer::new(16);
        let mut c = Core::new(rx, gtx, Arc::new(Shared::default()));
        c.set_format(48000.0, 2);
        (c, tx, grx)
    }

    fn load(tx: &mut rtrb::Producer<Command>, deck: usize, bpm: f64) {
        let sr = 48000u32;
        let samples = vec![0.1f32; sr as usize * 2 * 20];
        let t = Arc::new(Track::new(sr, samples));
        let id = t.id;
        tx.push(Command::Deck(deck, DeckCmd::Load(t))).ok();
        let grid = Some(Beatgrid::new(bpm, 0.0));
        tx.push(Command::Deck(deck, DeckCmd::SetBeatgrid { track_id: id, grid: grid.map(Box::new), auto_cue: None }))
            .ok();
    }

    #[test]
    fn sync_matches_tempo_and_phase() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 128.0);
        load(&mut tx, 1, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let mut out = vec![0.0; 1024];
        for _ in 0..100 {
            c.process(&mut out);
        }
        tx.push(Command::Deck(1, DeckCmd::Seek(3.1))).ok();
        tx.push(Command::Deck(1, DeckCmd::SetSync(true))).ok();
        tx.push(Command::Deck(1, DeckCmd::Play)).ok();
        c.process(&mut out);
        assert!((c.decks[1].effective_bpm().unwrap() - 128.0).abs() < 1e-9);
        for _ in 0..300 {
            c.process(&mut out);
        }
        let pa = c.decks[0].grid.unwrap().beat_at(c.decks[0].pos_secs()).rem_euclid(1.0);
        let pb = c.decks[1].grid.unwrap().beat_at(c.decks[1].pos_secs()).rem_euclid(1.0);
        let d = (pa - pb).abs();
        assert!(d < 0.01 || d > 0.99, "phase {pa} vs {pb}");
    }

    #[test]
    fn sync_follows_a_floating_grid() {
        use crate::track::Pin;
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        // Deck B: 16 beats over the first 9 s (≈106.7 BPM), then 100 BPM.
        let t = Arc::new(Track::new(48000, vec![0.1f32; 48000 * 2 * 20]));
        let id = t.id;
        tx.push(Command::Deck(1, DeckCmd::Load(t))).ok();
        let mut out = vec![0.0; 1024];
        let grid = Beatgrid::floating(100.0, &[Pin { beat: 0.0, time: 0.0 }, Pin { beat: 16.0, time: 9.0 }]);
        tx.push(Command::Deck(1, DeckCmd::SetBeatgrid { track_id: id, grid: grid.map(Box::new), auto_cue: None })).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        for _ in 0..50 {
            c.process(&mut out);
        }
        tx.push(Command::Deck(1, DeckCmd::SetSync(true))).ok();
        tx.push(Command::Deck(1, DeckCmd::Play)).ok();
        let phase = |c: &Core, i: usize| c.decks[i].grid.unwrap().beat_at(c.decks[i].pos_secs()).rem_euclid(1.0);
        let mut checked = [false; 2];
        for _ in 0..1200 {
            c.process(&mut out);
            let pos = c.decks[1].pos_secs();
            let part = if (4.0..8.5).contains(&pos) { 0 } else if pos > 9.5 { 1 } else { continue };
            assert!((c.decks[1].effective_bpm().unwrap() - 120.0).abs() < 1e-9, "at {pos} s");
            let d = (phase(&c, 0) - phase(&c, 1)).abs();
            assert!(d < 0.01 || d > 0.99, "phase at {pos} s: {d}");
            checked[part] = true;
        }
        assert_eq!(checked, [true, true], "both sides of the anchor");
    }

    #[test]
    fn replaced_track_goes_to_garbage() {
        let (mut c, mut tx, mut g) = core();
        load(&mut tx, 0, 120.0);
        load(&mut tx, 0, 120.0);
        let mut out = vec![0.0; 64];
        c.process(&mut out);
        assert!(g.pop().is_ok());
    }

    #[test]
    fn sampler_plays_over_the_crossfader_in_time_with_the_deck() {
        use crate::sampler::{PadSettings, SamplerCmd};
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::SetTempo(0.25))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        // Deck A faded out by the crossfader; the sampler is still heard.
        tx.push(Command::Mixer(MixerCmd::Crossfader(1.0))).ok();
        let s = Arc::new(Track::new(48000, vec![0.5f32; 48000 * 2]));
        tx.push(Command::Sampler(SamplerCmd::Load { pad: 3, sample: Some(s), settings: PadSettings::default() })).ok();
        tx.push(Command::Sampler(SamplerCmd::PadDown(3))).ok();
        let mut out = vec![0.0; 2048];
        c.process(&mut out);
        // 0.5 × sampler 0.8² × master 0.8.
        assert!((out[2000] - 0.256).abs() < 0.01, "{}", out[2000]);
        assert!(c.shared.snapshot().sampler.playing[3]);
        let t = c.sampler_tempo().expect("deck A is playing");
        assert!((t.step * 48000.0 * 60.0 - 150.0).abs() < 1e-6);
    }

    #[test]
    fn recording_copies_the_master_until_stopped() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let (rtx, mut rrx) = rtrb::RingBuffer::<f32>::new(1 << 16);
        tx.push(Command::Record(Some(rtx))).ok();
        let mut out = vec![0.0; 1024];
        c.process(&mut out);
        assert!(c.shared.snapshot().recording);
        let copy: Vec<f32> = (0..1024).map(|_| rrx.pop().unwrap()).collect();
        assert_eq!(copy, out, "the recording is what goes out");
        assert!(out.iter().any(|x| x.abs() > 0.01), "something is playing");

        tx.push(Command::Record(None)).ok();
        c.process(&mut out);
        assert!(rrx.is_abandoned() && rrx.is_empty());
        assert!(!c.shared.snapshot().recording);

        // A device change ends a recording too.
        let (rtx, rrx) = rtrb::RingBuffer::<f32>::new(16);
        tx.push(Command::Record(Some(rtx))).ok();
        c.process(&mut out);
        assert!(c.shared.snapshot().record_dropped > 0, "a full buffer counts lost frames");
        c.set_format(44100.0, 2);
        assert!(rrx.is_abandoned());
    }

    #[test]
    fn the_stream_gets_the_master_beside_a_recording() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        tx.push(Command::Deck(0, DeckCmd::SetPfl(true))).ok();
        tx.push(Command::Mixer(MixerCmd::RecordHeadphones(true))).ok();
        let (rtx, mut rrx) = rtrb::RingBuffer::<f32>::new(1 << 16);
        let (ctx, mut crx) = rtrb::RingBuffer::<f32>::new(1 << 16);
        tx.push(Command::Record(Some(rtx))).ok();
        tx.push(Command::Broadcast(Some(ctx))).ok();
        let mut out = vec![0.0; 1024];
        c.process(&mut out);
        let cast: Vec<f32> = std::iter::from_fn(|| crx.pop().ok()).collect();
        assert_eq!(cast, out, "the stream is what the audience hears");
        assert_eq!(std::iter::from_fn(|| rrx.pop().ok()).count(), 1024, "the recording goes on beside it");
        // A reader that falls behind loses blocks, and nothing else.
        let (ctx, crx) = rtrb::RingBuffer::<f32>::new(16);
        tx.push(Command::Broadcast(Some(ctx))).ok();
        c.process(&mut out);
        assert!(crx.is_empty());
        let dropped = c.shared.snapshot().record_dropped;
        assert_eq!(dropped, 0, "the stream's losses aren't the recording's");
        // A new rate: the stream takes up a new tap.
        c.set_format(44100.0, 2);
        assert!(crx.is_abandoned());
    }

    #[test]
    fn a_video_has_the_master_beside_a_recording_and_a_stream() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let mut taps = Vec::new();
        for start in [Command::Record, Command::Broadcast, Command::VideoTap] {
            let (p, r) = rtrb::RingBuffer::<f32>::new(1 << 16);
            tx.push(start(Some(p))).ok();
            taps.push(r);
        }
        let mut out = vec![0.0; 1024];
        c.process(&mut out);
        assert!(out.iter().any(|x| x.abs() > 0.01), "something is playing");
        for r in &mut taps {
            assert_eq!(std::iter::from_fn(|| r.pop().ok()).collect::<Vec<f32>>(), out);
        }
        // Each stops on its own; a new rate ends the video's too.
        tx.push(Command::Record(None)).ok();
        tx.push(Command::Broadcast(None)).ok();
        c.process(&mut out);
        assert!(taps[0].is_abandoned() && taps[1].is_abandoned() && !taps[2].is_abandoned());
        assert_eq!(std::iter::from_fn(|| taps[2].pop().ok()).collect::<Vec<f32>>(), out);
        c.set_format(44100.0, 2);
        assert!(taps[2].is_abandoned());
    }

    #[test]
    fn a_tap_left_behind_is_not_freed_by_the_audio_thread() {
        type Start = fn(Option<rtrb::Producer<f32>>) -> Command;
        type End = fn(&mut Core, &mut rtrb::Producer<Command>, Start);
        let (mut c, mut tx, _g) = core();
        let (left, waiting) = crossbeam_channel::unbounded();
        let mut taps = Vec::new();
        let stop: End = |_, tx, start| tx.push(start(None)).unwrap();
        let another: End = |_, tx, start| tx.push(start(Some(rtrb::RingBuffer::new(1 << 16).0))).unwrap();
        let new_rate: End = |c, _, _| c.set_format(44100.0, 2);
        let by_itself: End = |c, _, _| c.process(&mut vec![0.0; 48000 * 2]);
        let cases: [(Start, [End; 3]); 4] = [
            (Command::Record, [stop, another, new_rate]),
            (Command::Broadcast, [stop, another, new_rate]),
            (Command::VideoTap, [stop, another, new_rate]),
            (|p| Command::Capture(p.map(|p| (p, 0.5))), [stop, another, by_itself]),
        ];
        let mut out = vec![0.0; 1024];
        for (start, ends) in cases {
            for end in ends {
                let (p, tap) = crate::engine::RecordTap::kept(1 << 16, left.clone());
                tx.push(start(Some(p))).ok();
                c.process(&mut out);
                drop(tap);
                crate::engine::sweep(&mut taps, &waiting);
                assert_eq!(taps.len(), 1, "the engine still has its end, so the reader's waits");
                end(&mut c, &mut tx, start);
                c.process(&mut out);
                // Let go of while the other end was there: not freed by that.
                assert!(taps[0].is_abandoned());
                crate::engine::sweep(&mut taps, &waiting);
                assert!(taps.is_empty(), "now it is");
                c.set_format(48000.0, 2);
            }
        }
        // As a rule the engine goes first, and nothing has to wait.
        let (p, tap) = crate::engine::RecordTap::kept(16, left);
        drop(p);
        assert!(tap.closed());
        drop(tap);
        assert!(waiting.is_empty());
    }

    #[test]
    fn all_taps_of_the_engine_wait_for_it() {
        let e = crate::engine::Engine::new();
        drop([e.record_start(), e.broadcast_start(), e.video_tap_start(), e.capture_start(4.0)].map(Option::unwrap));
        let mut c = e.core.lock().unwrap();
        c.process(&mut [0.0; 1024]);
        let taps = [c.rec.as_ref(), c.cast.as_ref(), c.vid.as_ref(), c.capture.as_ref().map(|c| &c.tx)];
        assert!(taps.iter().all(|p| !p.unwrap().is_abandoned()));
    }

    #[test]
    fn a_tap_that_lost_sound_is_full() {
        let (mut c, mut tx, _g) = core();
        let (p, mut tap) = crate::engine::RecordTap::pair(BLOCK * 2 * 3);
        tx.push(Command::VideoTap(Some(p))).ok();
        let mut buf = Vec::new();
        for (blocks, full) in [(2, false), (3, true), (4, true), (1, false)] {
            c.process(&mut vec![0.0; BLOCK * 2 * blocks]);
            assert_eq!(tap.full(), full, "{blocks} blocks");
            buf.clear();
            tap.drain(&mut buf, usize::MAX);
            assert_eq!(buf.len(), BLOCK * 2 * blocks.min(3));
        }
    }

    #[test]
    fn records_the_headphones_when_asked() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        tx.push(Command::Deck(0, DeckCmd::SetPfl(true))).ok();
        tx.push(Command::Mixer(MixerCmd::MasterVolume(0.0))).ok();
        tx.push(Command::Mixer(MixerCmd::RecordHeadphones(true))).ok();
        let (rtx, mut rrx) = rtrb::RingBuffer::<f32>::new(1 << 16);
        tx.push(Command::Record(Some(rtx))).ok();
        let mut out = vec![0.0; 1024];
        c.process(&mut out);
        c.process(&mut out);
        let copy: Vec<f32> = std::iter::from_fn(|| rrx.pop().ok()).collect();
        assert!(copy[1024..].iter().all(|x| x.abs() > 0.01), "the cue is in the recording");
        assert!(c.master[..512].iter().all(|x| x.abs() < 1e-6), "while the master is silent");
    }

    #[test]
    fn master_effects_act_on_the_whole_mix() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let mut dry = vec![0.0; 48000];
        c.process(&mut dry);

        // Brake has no place on the master.
        tx.push(Command::Mixer(MixerCmd::MasterFx { slot: 0, kind: Some(FxKind::Brake) })).ok();
        c.process(&mut vec![0.0; 512]);
        assert_eq!(c.master_fx.slots[0].kind, None);

        // A full-depth gate on quarter beats cuts the mix in and out.
        tx.push(Command::Mixer(MixerCmd::MasterFx { slot: 0, kind: Some(FxKind::Cut) })).ok();
        tx.push(Command::Mixer(MixerCmd::MasterFxOn { slot: 0, on: true })).ok();
        let mut out = vec![0.0; 48000 * 2];
        c.process(&mut out);
        assert_eq!(c.shared.snapshot().master_fx_on, [true, false, false]);
        let quiet = out.chunks(480).filter(|w| w.iter().all(|x| x.abs() < 0.002)).count();
        assert!(quiet > 30, "gated: {quiet} silent 5 ms windows");

        tx.push(Command::Mixer(MixerCmd::MasterFxOn { slot: 0, on: false })).ok();
        c.process(&mut out);
        let quiet = out[4800..].chunks(480).filter(|w| w.iter().all(|x| x.abs() < 0.002)).count();
        assert!(quiet < 3, "open again: {quiet}");
    }

    #[test]
    fn mix_fx_echo_rings_on_after_the_deck_is_faded_out() {
        let (mut c, mut tx, _g) = core();
        // A 300 Hz tone (the echo filters out DC).
        let samples: Vec<f32> = (0..48000 * 20).flat_map(|i| {
            let x = 0.3 * (i as f32 * 300.0 * std::f32::consts::TAU / 48000.0).sin();
            [x, x]
        }).collect();
        let track = Arc::new(Track::new(48000, samples));
        tx.push(Command::Deck(0, DeckCmd::Load(track.clone()))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        tx.push(Command::Mixer(MixerCmd::MixFx(Some(ColorFx::Echo)))).ok();
        let mut out = vec![0.0; 48000];
        c.process(&mut out);
        // At A's side the deck is untouched: Mix FX off gives the same.
        let mut plain = core();
        plain.1.push(Command::Deck(0, DeckCmd::Load(track))).ok();
        plain.1.push(Command::Deck(0, DeckCmd::Play)).ok();
        let mut want = vec![0.0; 48000];
        plain.0.process(&mut want);
        assert_eq!(out, want, "no effect at A's side");

        // Fade over to B: A's echo is heard, then still heard with A cut.
        for step in 1..=10 {
            tx.push(Command::Mixer(MixerCmd::Crossfader(step as f32 / 10.0))).ok();
            c.process(&mut out[..4800]);
        }
        tx.push(Command::Deck(0, DeckCmd::Pause)).ok();
        let mut tail = vec![0.0; 48000];
        c.process(&mut tail);
        let peak = tail[24000..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak > 0.002, "echo tail after the fade: {peak}");

        // Switched off: nothing more is added once the tails are gone.
        tx.push(Command::Mixer(MixerCmd::MixFx(None))).ok();
        for _ in 0..12 {
            c.process(&mut tail);
        }
        assert!(tail.iter().all(|&x| x == 0.0));
    }

    #[test]
    fn mix_fx_roll_and_pitch_follow_the_crossfader() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        tx.push(Command::Mixer(MixerCmd::MixFx(Some(ColorFx::Roll)))).ok();
        let mut out = vec![0.0; 4800];
        c.process(&mut out);
        assert!(c.decks[0].active_loop().is_none(), "nothing at A's side");
        tx.push(Command::Mixer(MixerCmd::Crossfader(0.9))).ok();
        c.process(&mut out);
        assert!(c.decks[0].active_loop().is_some(), "A rolls as it is faded out");
        tx.push(Command::Mixer(MixerCmd::Crossfader(-1.0))).ok();
        c.process(&mut out);
        assert!(c.decks[0].active_loop().is_none(), "and lets go when it comes back");

        tx.push(Command::Mixer(MixerCmd::MixFx(Some(ColorFx::Pitch)))).ok();
        tx.push(Command::Mixer(MixerCmd::Crossfader(0.5))).ok();
        c.process(&mut out);
        assert_eq!(c.decks[0].heard_shift(), -6.0, "half way over: half an octave down");
        tx.push(Command::Mixer(MixerCmd::MixFx(None))).ok();
        c.process(&mut out);
        assert_eq!(c.decks[0].heard_shift(), 0.0);
    }

    /// A one-second sample of 0.5 DC on pad 0, playing (stutter).
    fn sampler_pad(tx: &mut rtrb::Producer<Command>) {
        let t = Arc::new(Track::new(48000, vec![0.5; 48000 * 2]));
        let settings = PadSettings { volume: 1.0, ..PadSettings::default() };
        tx.push(Command::Sampler(SamplerCmd::Volume(1.0))).ok();
        tx.push(Command::Sampler(SamplerCmd::Load { pad: 0, sample: Some(t), settings })).ok();
        tx.push(Command::Sampler(SamplerCmd::PadDown(0))).ok();
    }

    #[test]
    fn sampler_through_a_deck_follows_its_fader() {
        let (mut c, mut tx, _g) = core();
        sampler_pad(&mut tx);
        tx.push(Command::Mixer(MixerCmd::MasterVolume(1.0))).ok();
        let mut out = vec![0.0; 4800];
        c.process(&mut out);
        assert!(out[4000].abs() > 0.2, "straight to the master: {}", out[4000]);
        // Through deck B, with no track on it: B's fader shuts it.
        tx.push(Command::Sampler(SamplerCmd::Route(Some(1)))).ok();
        tx.push(Command::Deck(1, DeckCmd::SetVolume(0.0))).ok();
        c.process(&mut out);
        c.process(&mut out);
        assert!(out[2000..].iter().all(|v| v.abs() < 1e-4), "B's fader is down");
        tx.push(Command::Deck(1, DeckCmd::SetVolume(1.0))).ok();
        c.process(&mut out);
        c.process(&mut out);
        assert!(out[4000].abs() > 0.2, "B's fader up: {}", out[4000]);
    }

    #[test]
    fn external_mixer_sends_each_deck_to_its_own_pair() {
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::ExternalMixer);
        load(&mut tx, 0, 120.0);
        let b = Arc::new(Track::new(48000, vec![0.3f32; 48000 * 2 * 5]));
        tx.push(Command::Deck(1, DeckCmd::Load(b))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        tx.push(Command::Deck(1, DeckCmd::Play)).ok();
        // The program's fader, crossfader and Mix FX do not touch what goes out.
        tx.push(Command::Mixer(MixerCmd::Crossfader(1.0))).ok();
        tx.push(Command::Mixer(MixerCmd::MixFx(Some(ColorFx::Echo)))).ok();
        tx.push(Command::Deck(0, DeckCmd::SetVolume(0.0))).ok();
        tx.push(Command::Deck(1, DeckCmd::SetPfl(true))).ok();
        let mut out = vec![0.0; 4 * 2048];
        for _ in 0..3 {
            c.process(&mut out);
        }
        let f = 2000 * 4;
        assert!((out[f] - 0.1).abs() < 1e-3 && (out[f + 1] - 0.1).abs() < 1e-3, "A on 1-2: {}", out[f]);
        assert!((out[f + 2] - 0.3).abs() < 1e-3 && (out[f + 3] - 0.3).abs() < 1e-3, "B on 3-4: {}", out[f + 2]);
        // A sampler of its own joins deck A's pair.
        sampler_pad(&mut tx);
        c.process(&mut out);
        c.process(&mut out);
        assert!(out[f] > 0.3, "sampler with A: {}", out[f]);
        assert!((out[f + 2] - 0.3).abs() < 1e-3, "not with B");
        assert_eq!(c.shared.snapshot().headphone_peak, [0.0, 0.0], "no headphones out");

        // An 8-output card: decks C and D get 5-6 and 7-8.
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 8);
        c.set_routing(Routing::ExternalMixer);
        let d = Arc::new(Track::new(48000, vec![0.2f32; 48000 * 2 * 5]));
        tx.push(Command::Deck(3, DeckCmd::Load(d))).ok();
        tx.push(Command::Deck(3, DeckCmd::Play)).ok();
        let mut out = vec![0.0; 8 * 2048];
        for _ in 0..3 {
            c.process(&mut out);
        }
        let f = 2000 * 8;
        assert!((out[f + 6] - 0.2).abs() < 1e-3 && (out[f + 7] - 0.2).abs() < 1e-3, "D on 7-8: {}", out[f + 6]);
        assert_eq!(out[f..f + 6], [0.0; 6], "nothing else");
    }

    /// A deck playing a rising ramp: the level tells where in the track it is.
    fn sandbox_core() -> (Core, rtrb::Producer<Command>, rtrb::Consumer<Garbage>) {
        let (mut c, mut tx, g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::MasterHeadphones);
        let n = 48000 * 20;
        let ramp: Vec<f32> = (0..n).flat_map(|i| [0.4 * i as f32 / n as f32; 2]).collect();
        tx.push(Command::Deck(0, DeckCmd::Load(Arc::new(Track::new(48000, ramp))))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        (c, tx, g)
    }

    /// Master and headphones (left) at the end of a 2048-frame callback.
    fn sandbox_run(c: &mut Core, blocks: usize) -> (f32, f32) {
        let mut out = vec![0.0; 4 * 2048];
        for _ in 0..blocks {
            c.process(&mut out);
        }
        (out[2047 * 4], out[2047 * 4 + 2])
    }

    #[test]
    fn the_sandbox_keeps_the_audience_on_the_track() {
        let (mut c, mut tx, _g) = sandbox_core();
        let (m0, _) = sandbox_run(&mut c, 10);
        let p0 = c.shared.snapshot().decks[0].position;
        // Master level per second of track.
        let per_sec = m0 as f64 / p0;

        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        sandbox_run(&mut c, 1);
        let s = c.shared.snapshot().sandbox.expect("sandbox on");
        assert_eq!(s.deck, 0);

        // A rehearsal: back to 15 s, crossfader to the other side, a kill.
        tx.push(Command::Deck(0, DeckCmd::Seek(15.0))).ok();
        tx.push(Command::Mixer(MixerCmd::Crossfader(1.0))).ok();
        tx.push(Command::Deck(0, DeckCmd::SetEq(2, -1.0))).ok();
        tx.push(Command::Deck(0, DeckCmd::SetPfl(true))).ok();
        tx.push(Command::Deck(0, DeckCmd::HotCue(3))).ok();
        let (m, phones) = sandbox_run(&mut c, 20);
        let snap = c.shared.snapshot();
        let heard = snap.sandbox.unwrap().position;
        assert!(snap.decks[0].position > 15.0, "the deck itself moved: {}", snap.decks[0].position);
        assert!((heard - p0 - 21.0 * 2048.0 / 48000.0).abs() < 0.05, "the copy plays on: {heard}");
        assert!((m as f64 - heard * per_sec).abs() < 0.01, "the audience hears the copy: {m} vs {}", heard * per_sec);
        assert!(phones > m * 1.5, "the headphones hear the deck at 15 s: {phones} vs {m}");

        // The end: the mixer put back as it was, the deck takes over from the
        // copy, without a jump in the master.
        tx.push(Command::Mixer(MixerCmd::Crossfader(0.0))).ok();
        tx.push(Command::Deck(0, DeckCmd::SetEq(2, 0.0))).ok();
        tx.push(Command::Mixer(MixerCmd::Sandbox(false))).ok();
        let mut out = vec![0.0; 4 * 2048];
        let mut last = m;
        for _ in 0..4 {
            c.process(&mut out);
            for f in out.chunks_exact(4) {
                assert!((f[0] - last).abs() < 0.002, "a jump in the master: {last} → {}", f[0]);
                last = f[0];
            }
        }
        let snap = c.shared.snapshot();
        assert!(snap.sandbox.is_none(), "over");
        assert!(snap.decks[0].playing);
        assert!(snap.decks[0].hot_cues[3] == Some(15.0), "the cue set in the rehearsal stays");
        assert!((last as f64 - snap.decks[0].position * per_sec).abs() < 0.01, "the deck is where the copy was");
    }

    /// The sandbox over a track with sides of its own: 0.3 and 0.1 in the
    /// hall, 0.1 and 0.5 at 10 s, where the rehearsal is.
    fn sides_core(routing: Routing, split: bool) -> (Core, rtrb::Producer<Command>) {
        let (mut c, mut tx, _g) = sandbox_core();
        c.set_routing(routing);
        let sides: Vec<f32> = (0..48000 * 20).flat_map(|i| if i < 480_000 { [0.3, 0.1] } else { [0.1, 0.5] }).collect();
        tx.push(Command::Deck(0, DeckCmd::Load(Arc::new(Track::new(48000, sides))))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        tx.push(Command::Mixer(MixerCmd::SandboxSplit(split))).ok();
        (c, tx)
    }

    fn frames(c: &mut Core, blocks: usize) -> Vec<[f32; 4]> {
        let mut out = vec![0.0; blocks * BLOCK * 4];
        c.process(&mut out);
        out.chunks_exact(4).map(|f| [f[0], f[1], f[2], f[3]]).collect()
    }

    #[test]
    fn the_sandbox_can_have_an_ear_for_the_hall_and_one_for_the_rehearsal() {
        let near = |f: [f32; 4], to: [f32; 4]| assert!(f.iter().zip(to).all(|(a, b)| (a - b).abs() < 1e-3), "{f:?}, not {to:?}");
        let (mut c, mut tx) = sides_core(Routing::MasterHeadphones, true);
        // Outside the sandbox: stereo, as ever. (Master and headphones at 0.8.)
        near(*frames(&mut c, 40).last().unwrap(), [0.24, 0.08, 0.192, 0.064]);
        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        tx.push(Command::Deck(0, DeckCmd::Seek(12.0))).ok();
        let f = *frames(&mut c, 40).last().unwrap();
        assert!(c.shared.snapshot().sandbox.is_some());
        near(f, [0.24, 0.08, 0.128, 0.192]);
        // The cue, and the blend of it with the mix, are the right ear's.
        tx.push(Command::Deck(0, DeckCmd::SetPfl(true))).ok();
        near(*frames(&mut c, 40).last().unwrap(), [0.24, 0.08, 0.128, 0.24]);
        tx.push(Command::Mixer(MixerCmd::HeadphoneMix(0.5))).ok();
        near(*frames(&mut c, 40).last().unwrap(), [0.24, 0.08, 0.128, 0.216]);
        // A recording of the headphones has the ears as they are heard.
        let (p, mut r) = rtrb::RingBuffer::<f32>::new(1 << 16);
        tx.push(Command::Mixer(MixerCmd::RecordHeadphones(true))).ok();
        tx.push(Command::Record(Some(p))).ok();
        let heard: Vec<f32> = frames(&mut c, 4).iter().flat_map(|f| [f[2], f[3]]).collect();
        assert_eq!(std::iter::from_fn(|| r.pop().ok()).collect::<Vec<f32>>(), heard);
        // Over: both ears hear the deck, where the audience is.
        tx.push(Command::Mixer(MixerCmd::Sandbox(false))).ok();
        near(*frames(&mut c, 40).last().unwrap(), [0.24, 0.08, 0.216, 0.072]);
    }

    #[test]
    fn different_ears_come_and_go_smoothly_and_leave_the_rest_alone() {
        let run = |routing: Routing, split: bool, switch: bool| {
            let (mut c, mut tx) = sides_core(routing, split);
            let mut all = frames(&mut c, 20);
            tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
            tx.push(Command::Deck(0, DeckCmd::Seek(12.0))).ok();
            all.extend(frames(&mut c, 20));
            for on in [true, false] {
                if switch {
                    tx.push(Command::Mixer(MixerCmd::SandboxSplit(on))).ok();
                }
                all.extend(frames(&mut c, 20));
            }
            all
        };
        let plain = run(Routing::MasterHeadphones, false, false);
        let switched = run(Routing::MasterHeadphones, false, true);
        let (on, off) = (40 * BLOCK, 60 * BLOCK);
        assert!(switched.iter().zip(&plain).all(|(a, b)| a[..2] == b[..2]), "the hall hears none of it");
        assert!((switched[off - 1][2] - 0.128).abs() < 1e-3 && (switched[off - 1][3] - 0.192).abs() < 1e-3, "{:?}", switched[off - 1]);
        let step = switched[on - 1..].windows(2).flat_map(|w| [w[1][2] - w[0][2], w[1][3] - w[0][3]]).fold(0.0f32, |m, d| m.max(d.abs()));
        assert!(step < 0.001, "a step of {step}");
        // Off again, the output is the same to the bit, 10 ms later.
        assert_eq!(switched[..on], plain[..on]);
        assert_eq!(switched[off + 481..], plain[off + 481..]);
        // One channel is all a split cable has for the headphones.
        assert_eq!(run(Routing::SplitMono, true, true), run(Routing::SplitMono, false, false));
    }

    #[test]
    fn stems_reach_the_rehearsal_and_go_out_to_be_freed() {
        let (mut c, mut tx, mut g) = sandbox_core();
        let tone: Vec<f32> = (0..48000 * 3).flat_map(|i| [(i as f32 * 0.05).sin() * 0.3; 2]).collect();
        let track = Arc::new(Track::new(48000, tone));
        tx.push(Command::Deck(0, DeckCmd::Load(track.clone()))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        c.process(&mut vec![0.0; 4 * 256]);
        let parts = Arc::new(crate::stems::separate(&track, 2, &crate::stems::Job::default()).unwrap());
        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        // Parts arriving during the rehearsal stay with the deck after it.
        tx.push(Command::Deck(0, DeckCmd::SetStems(parts.clone()))).ok();
        let mut g0 = crate::stems::ALL_ON;
        g0[2] = 0.0;
        tx.push(Command::Deck(0, DeckCmd::SetStemGains(g0))).ok();
        c.process(&mut vec![0.0; 4 * 256]);
        let snap = c.shared.snapshot();
        assert!(snap.decks[0].stems && snap.decks[0].stem_gains[2] == 0.0);
        tx.push(Command::Mixer(MixerCmd::Sandbox(false))).ok();
        c.process(&mut vec![0.0; 4 * 256]);
        let snap = c.shared.snapshot();
        assert!(snap.decks[0].stems && snap.decks[0].stem_gains[2] == 0.0, "kept after the rehearsal");
        // The copy's parts went out; the deck still holds its own.
        let mut freed = 0;
        while let Ok(x) = g.pop() {
            if matches!(x, Garbage::Stems(_)) {
                freed += 1;
            }
        }
        assert_eq!(freed, 1);
        assert_eq!(Arc::strong_count(&parts), 2);
        // A new track: the parts go out too, levels back to all on.
        tx.push(Command::Deck(0, DeckCmd::Load(Arc::new(Track::new(48000, vec![0.0; 960]))))).ok();
        c.process(&mut vec![0.0; 4 * 256]);
        while g.pop().is_ok() {}
        assert_eq!(Arc::strong_count(&parts), 1);
        let snap = c.shared.snapshot();
        assert!(!snap.decks[0].stems && snap.decks[0].stem_gains == crate::stems::ALL_ON);
    }

    #[test]
    fn commands_in_one_block_free_nothing_in_the_callback() {
        use crate::command::Censor;
        let tone = || Arc::new(Track::new(48000, (0..48000).flat_map(|i| [(i as f32 * 0.05).sin() * 0.3; 2]).collect()));
        let split = |t: &Track| Arc::new(crate::stems::separate(t, 2, &crate::stems::Job::default()).unwrap());
        let quiet = |t: &Track| Arc::new(Censor { track_id: t.id, zones: vec![(0.1, 0.2)], voice: true });
        let (mut c, mut tx, mut g) = sandbox_core();
        let mut run = |c: &mut Core, cmds: Vec<Command>| {
            cmds.into_iter().for_each(|x| tx.push(x).ok().unwrap());
            c.process(&mut vec![0.0; 4 * 256]);
        };

        // Weak references tell: what a deck lets go of is still there after
        // the callback, waiting in the queue, and gone once that is emptied.
        let (t1, t2) = (tone(), tone());
        let (a, b, last) = (split(&t1), split(&t1), split(&t2));
        let (x, y) = (quiet(&t2), quiet(&t2));
        let gone = [Arc::downgrade(&a), Arc::downgrade(&b)];
        let gone_censor = [Arc::downgrade(&x), Arc::downgrade(&y)];
        let kept = Arc::downgrade(&last);
        let cmds = [
            DeckCmd::Load(t1),
            DeckCmd::SetStems(a),
            DeckCmd::SetStems(b),
            DeckCmd::Load(t2.clone()),
            DeckCmd::SetStems(last),
            DeckCmd::SetCensor(Some(x)),
            DeckCmd::SetCensor(Some(y)),
            DeckCmd::SetCensor(None),
            DeckCmd::Play,
        ];
        run(&mut c, cmds.into_iter().map(|x| Command::Deck(0, x)).collect());
        assert!(gone.iter().all(|p| p.strong_count() == 1), "parts freed in the callback");
        assert!(gone_censor.iter().all(|p| p.strong_count() == 1), "censoring freed in the callback");
        while g.pop().is_ok() {}
        assert!(gone.iter().all(|p| p.strong_count() == 0) && gone_censor.iter().all(|p| p.strong_count() == 0));
        assert_eq!(kept.strong_count(), 1, "the deck holds the last ones");

        // Better parts come during a rehearsal; it ends and another track is
        // loaded, all in one block.
        run(&mut c, vec![Command::Mixer(MixerCmd::Sandbox(true))]);
        assert!(c.shared.snapshot().sandbox.is_some());
        let better = split(&t2);
        let new = Arc::downgrade(&better);
        run(&mut c, vec![Command::Deck(0, DeckCmd::SetStems(better))]);
        while g.pop().is_ok() {}
        assert_eq!(kept.strong_count(), 1, "what the audience hears");
        run(&mut c, vec![Command::Mixer(MixerCmd::Sandbox(false)), Command::Deck(0, DeckCmd::Load(tone()))]);
        assert!(kept.strong_count() == 1 && new.strong_count() == 2, "{} {}", kept.strong_count(), new.strong_count());
        while g.pop().is_ok() {}
        assert!(kept.strong_count() == 0 && new.strong_count() == 0);
    }

    #[test]
    fn the_sandbox_takes_over_a_key_locked_deck_smoothly() {
        let (mut c, mut tx, _g) = sandbox_core();
        tx.push(Command::Deck(0, DeckCmd::SetKeyLock(true))).ok();
        tx.push(Command::Deck(0, DeckCmd::SetTempo(0.06))).ok();
        let (m0, _) = sandbox_run(&mut c, 20);
        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        // The rehearsal stops the deck at once: whatever the master plays
        // now comes from the copy.
        tx.push(Command::Deck(0, DeckCmd::Pause)).ok();
        let mut out = vec![0.0; 4 * 2048];
        let mut low = f32::MAX;
        for _ in 0..4 {
            c.process(&mut out);
            low = out.chunks_exact(4).map(|f| f[0]).fold(low, f32::min);
        }
        assert!(c.shared.snapshot().sandbox.is_some());
        assert!(low > m0 * 0.97, "no dip as the copy takes over: {low} vs {m0}");
    }

    #[test]
    fn the_sandbox_needs_one_plain_deck_and_headphones() {
        let refused = |setup: &dyn Fn(&mut Core, &mut rtrb::Producer<Command>)| {
            let (mut c, mut tx, _g) = sandbox_core();
            sandbox_run(&mut c, 2);
            setup(&mut c, &mut tx);
            sandbox_run(&mut c, 2);
            tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
            sandbox_run(&mut c, 2);
            c.shared.snapshot().sandbox.is_none()
        };
        assert!(!refused(&|_, _| {}), "a plain deck: on");
        assert!(refused(&|c, _| c.set_routing(Routing::Master)), "no headphones out");
        assert!(refused(&|c, _| c.set_format(48000.0, 2)), "master + headphones on two outputs");
        assert!(
            refused(&|_, tx| {
                load(tx, 1, 120.0);
                tx.push(Command::Deck(1, DeckCmd::Play)).ok();
            }),
            "two decks playing"
        );
        assert!(refused(&|_, tx| drop(tx.push(Command::Deck(0, DeckCmd::AutoLoop(4.0))))), "a loop");
        assert!(refused(&|_, tx| drop(tx.push(Command::Deck(0, DeckCmd::SetVolume(0.0))))), "not heard");
        assert!(
            refused(&|_, tx| drop(tx.push(Command::Mixer(MixerCmd::MasterFxOn { slot: 0, on: true })))),
            "master effects"
        );
    }

    #[test]
    fn a_timecode_record_drives_the_deck() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        let mut out = vec![0.0; 2 * 480];
        let run = |c: &mut Core, out: &mut Vec<f32>, blocks: usize| {
            for _ in 0..blocks {
                c.process(out);
            }
        };
        let tc = |c: &Core, v: f64| c.shared.decks[0].timecode.set(v);
        tc(&c, 1.0);
        run(&mut c, &mut out, 100); // 1 s
        assert!(c.decks[0].playing, "the record plays the deck");
        let p1 = c.decks[0].pos_secs();
        assert!((p1 - 1.0).abs() < 0.01, "{p1}");
        assert!(c.decks[0].tempo.abs() < 1e-6);
        tc(&c, 1.06);
        run(&mut c, &mut out, 100);
        assert!((c.decks[0].pos_secs() - p1 - 1.06).abs() < 0.01);
        assert!((c.decks[0].tempo - 0.06).abs() < 0.001, "the tempo follows: {}", c.decks[0].tempo);
        let p2 = c.decks[0].pos_secs();
        tc(&c, -1.0);
        run(&mut c, &mut out, 50);
        assert!((p2 - c.decks[0].pos_secs() - 0.5).abs() < 0.01, "backwards");
        assert!((c.decks[0].tempo - 0.06).abs() < 0.001, "a scratch keeps the tempo");
        tc(&c, 0.0);
        run(&mut c, &mut out, 10);
        let p3 = c.decks[0].pos_secs();
        run(&mut c, &mut out, 10);
        assert!(!c.decks[0].playing && c.decks[0].pos_secs() == p3, "the record stands");
        assert!(out.iter().all(|v| v.abs() < 1e-6), "silent");
        // Timecode off: the deck carries on at the record's last speed.
        tc(&c, 1.06);
        run(&mut c, &mut out, 5);
        tc(&c, f64::NAN);
        run(&mut c, &mut out, 100);
        assert!(c.decks[0].playing);
        let snap = c.shared.snapshot();
        assert_eq!(snap.decks[0].timecode, None);
        assert!((snap.decks[0].tempo - 0.06).abs() < 0.001);
    }

    #[test]
    fn the_needle_places_the_deck_as_its_mode_says() {
        use crate::timecode::TimecodeMode::*;
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        load(&mut tx, 1, 120.0);
        // What the input tells: the needle at `pos`, put down there or not.
        let needle = |c: &Core, pos: f64, drop: bool| {
            let s = &c.shared.decks[0];
            s.timecode.set(1.0);
            s.timecode_pos.set(pos);
            s.timecode_locked.store(true, Relaxed);
            s.timecode_drops.fetch_add(drop as u32, std::sync::atomic::Ordering::Release);
        };
        let mode = |c: &Core, m: crate::timecode::TimecodeMode| c.shared.decks[0].timecode_mode.store(m as u8, Relaxed);
        let block = 512.0 / 48000.0;
        // Relative: played from where it was.
        needle(&c, 9.0, false);
        run_blocks(&mut c, 1);
        needle(&c, 9.0, true);
        run_blocks(&mut c, 1);
        assert!((c.decks[0].pos_secs() - 2.0 * block).abs() < 1e-6, "{}", c.decks[0].pos_secs());
        let s = &c.shared.snapshot().decks[0];
        assert_eq!((s.timecode_pos, s.timecode_locked, s.timecode_mode, s.held_by_needle()), (Some(9.0), true, Relative, false));
        // Smart: with the next drop only.
        mode(&c, Smart);
        run_blocks(&mut c, 1);
        assert!((c.decks[0].pos_secs() - 3.0 * block).abs() < 1e-6, "{}", c.decks[0].pos_secs());
        needle(&c, 9.0, true);
        run_blocks(&mut c, 1);
        assert!((c.decks[0].pos_secs() - 9.0 - block).abs() < 1e-6, "{}", c.decks[0].pos_secs());
        assert!(!c.shared.snapshot().decks[0].held_by_needle());
        // Absolute: at once.
        mode(&c, Absolute);
        needle(&c, 14.0, false);
        run_blocks(&mut c, 1);
        assert!((c.decks[0].pos_secs() - 14.0).abs() < 0.02, "{}", c.decks[0].pos_secs());
        send(&mut tx, 1, [DeckCmd::Seek(3.0), DeckCmd::Play]);
        tx.push(Command::CloneDeck { from: 1, to: 0 }).ok();
        run_blocks(&mut c, 1);
        // (A copy of another deck: its track, but the needle's place.)
        run_blocks(&mut c, 1);
        let decks = c.shared.snapshot().decks;
        assert!(decks[0].held_by_needle() && decks[0].track_id == decks[1].track_id);
        assert!((c.decks[0].pos_secs() - 14.0).abs() < 0.05, "{}", c.decks[0].pos_secs());
        // The other way it goes, and the copy is free.
        tx.push(Command::CloneDeck { from: 0, to: 1 }).ok();
        run_blocks(&mut c, 1);
        assert!((c.decks[1].pos_secs() - c.decks[0].pos_secs()).abs() < 0.02);
        send(&mut tx, 1, [DeckCmd::Seek(3.0)]);
        run_blocks(&mut c, 1);
        assert!((c.decks[1].pos_secs() - 3.0).abs() < 0.02);
    }

    fn beat_of(c: &Core, i: usize) -> f64 {
        c.decks[i].grid.unwrap().beat_at(c.decks[i].pos_secs())
    }

    /// Seconds between the beats of two decks, given beats per second.
    fn phase_apart(c: &Core, a: usize, b: usize, per_sec: f64) -> f64 {
        let d = (beat_of(c, a) - beat_of(c, b)).rem_euclid(1.0);
        d.min(1.0 - d) / per_sec
    }

    fn run_blocks(c: &mut Core, blocks: usize) {
        let mut out = vec![0.0; 1024];
        (0..blocks).for_each(|_| c.process(&mut out));
    }

    fn send(tx: &mut rtrb::Producer<Command>, deck: usize, cmds: impl IntoIterator<Item = DeckCmd>) {
        cmds.into_iter().for_each(|x| tx.push(Command::Deck(deck, x)).ok().unwrap());
    }

    fn scratch(id: u32, travel: f64) -> DeckCmd {
        use crate::scratch::{Curve, Pattern, ScratchRun, Stroke};
        let there = Stroke { beats: 0.5, travel, curve: Curve::Even };
        let pattern = Pattern::new(&[there, Stroke { travel: -travel, ..there }], &[]).unwrap();
        DeckCmd::ScratchPlay(Box::new(ScratchRun { id, pattern, over: false, quantize: true }))
    }

    #[test]
    fn a_paused_deck_is_scratched_in_time_with_the_playing_one() {
        let (mut c, mut tx, mut g) = core();
        load(&mut tx, 0, 120.0);
        load(&mut tx, 1, 90.0);
        send(&mut tx, 0, [DeckCmd::SetTempo(0.25), DeckCmd::Seek(1.1), DeckCmd::Play]);
        send(&mut tx, 1, [DeckCmd::Seek(5.0)]);
        run_blocks(&mut c, 3);
        while g.pop().is_ok() {}
        send(&mut tx, 1, [scratch(3, 0.5)]);
        run_blocks(&mut c, 1);
        assert!(matches!(g.pop(), Ok(Garbage::Scratch(_))), "the box goes out to be freed");
        let snap = c.shared.snapshot().decks[1].clone();
        let waiting = snap.scratch.expect("a scratch");
        assert_eq!((waiting.id, waiting.beat, waiting.over), (3, None, false));
        run_blocks(&mut c, 60);
        for _ in 0..200 {
            run_blocks(&mut c, 1);
            let d = c.shared.snapshot().decks[1].clone();
            let s = d.scratch.expect("held: it goes round");
            let off = (s.beat.unwrap() - beat_of(&c, 0)).rem_euclid(1.0);
            assert!(off.min(1.0 - off) < 1e-6, "off the beat by {off}");
            // Half a beat of record in half a beat: the deck's own speed.
            assert!((s.rate.abs() - 1.0).abs() < 1e-6, "{}", s.rate);
            assert!(!d.playing && d.position == 5.0 && d.rate == 0.0, "the deck itself stands");
            // Half a beat at 150 BPM.
            assert!((5.0..=5.2 + 1e-6).contains(&s.position), "{}", s.position);
        }
        send(&mut tx, 1, [DeckCmd::ScratchEnd(3)]);
        run_blocks(&mut c, 45);
        assert_eq!(c.shared.snapshot().decks[1].scratch, None);
    }

    #[test]
    fn the_window_is_told_of_the_helpers() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        send(&mut tx, 0, [DeckCmd::SetNoReverse(true), DeckCmd::SetBeatHold(true)]);
        run_blocks(&mut c, 1);
        let json = serde_json::to_value(&c.shared.snapshot().decks[0]).unwrap();
        assert_eq!((&json["noReverse"], &json["beatHold"], &json["scratch"]), (&true.into(), &true.into(), &serde_json::Value::Null));
        // (Three tenths of a beat in: it waits for the next one.)
        send(&mut tx, 0, [DeckCmd::Seek(0.15), DeckCmd::Play, scratch(7, 0.5)]);
        run_blocks(&mut c, 1);
        let json = serde_json::to_value(&c.shared.snapshot().decks[0]).unwrap();
        assert_eq!(json["scratch"]["id"], 7);
        assert!(json["scratch"]["beat"].is_null() && json["scratch"]["position"].is_number());
    }

    #[test]
    fn a_synced_deck_that_keeps_the_beat_takes_its_leader_along() {
        // The second pair syncs at half the leader's tempo.
        for (lead, bpm) in [(124.0, 120.0), (174.0, 88.0)] {
            let (mut c, mut tx, _g) = core();
            load(&mut tx, 0, lead);
            load(&mut tx, 1, bpm);
            send(&mut tx, 0, [DeckCmd::Seek(0.7), DeckCmd::Play]);
            send(&mut tx, 1, [DeckCmd::SetBeatHold(true), DeckCmd::Play, DeckCmd::SetSync(true)]);
            run_blocks(&mut c, 20);
            let m = Core::multiplier(bpm, lead);
            let half_beats = |c: &Core| {
                let d = (beat_of(c, 0) * m - beat_of(c, 1)).rem_euclid(1.0);
                d.min(1.0 - d) * 60.0 / bpm
            };
            assert!(half_beats(&c) < 0.001, "in phase to begin with");
            send(&mut tx, 1, [DeckCmd::SetTempo(0.08)]);
            // Ten seconds.
            for _ in 0..937 {
                run_blocks(&mut c, 1);
                let (a, b) = (c.decks[0].effective_bpm().unwrap(), c.decks[1].effective_bpm().unwrap());
                assert!((a * m - b).abs() < 1e-9 && (b - bpm * 1.08).abs() < 1e-9, "{a} and {b}");
                assert!(half_beats(&c) < 0.001, "{} s apart", half_beats(&c));
            }
            assert!(c.decks[1].sync && !c.decks[0].sync);
        }
    }

    #[test]
    fn a_tempo_the_leader_cannot_follow_ends_sync_as_ever() {
        let after = |setup: &[(usize, DeckCmd)], tempo: f64| {
            let (mut c, mut tx, _g) = core();
            load(&mut tx, 0, 124.0);
            load(&mut tx, 1, 120.0);
            send(&mut tx, 0, [DeckCmd::Play]);
            send(&mut tx, 1, [DeckCmd::SetBeatHold(true), DeckCmd::Play, DeckCmd::SetSync(true)]);
            for (i, x) in setup {
                send(&mut tx, *i, [x.clone()]);
            }
            run_blocks(&mut c, 10);
            send(&mut tx, 1, [DeckCmd::SetTempo(tempo)]);
            run_blocks(&mut c, 1);
            (c.decks[1].sync, c.decks[0].tempo, c.decks[1].tempo)
        };
        let (sync, lead, own) = after(&[], 0.1);
        assert!(sync && (lead - (132.0 / 124.0 - 1.0)).abs() < 1e-9 && (own - 0.1).abs() < 1e-9);
        assert_eq!(after(&[], 1.9), (false, 0.0, 1.9), "over the leader's reach");
        assert_eq!(after(&[], -0.6), (false, 0.0, -0.6), "under it");
        assert_eq!(after(&[(1, DeckCmd::SetBeatHold(false))], 0.1), (false, 0.0, 0.1), "without the helper");
        assert!(!after(&[(0, DeckCmd::SetSync(true))], 0.1).0, "the leader follows itself");
        // The helper does not switch sync on.
        assert!(!after(&[(1, DeckCmd::SetSync(false))], 0.1).0);
        // A leader on timecode has its tempo from the record.
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 124.0);
        load(&mut tx, 1, 120.0);
        c.shared.decks[0].timecode.set(1.0);
        send(&mut tx, 1, [DeckCmd::SetBeatHold(true), DeckCmd::Play, DeckCmd::SetSync(true)]);
        run_blocks(&mut c, 10);
        send(&mut tx, 1, [DeckCmd::SetTempo(0.1)]);
        run_blocks(&mut c, 1);
        assert!(!c.decks[1].sync && c.decks[0].tempo.abs() < 1e-6);
    }

    #[test]
    fn a_hand_or_a_nudge_ends_in_phase_with_the_leader() {
        let after = |hold: bool, cmds: [DeckCmd; 2], end: DeckCmd| {
            let (mut c, mut tx, _g) = core();
            load(&mut tx, 0, 124.0);
            load(&mut tx, 1, 120.0);
            send(&mut tx, 0, [DeckCmd::Play]);
            send(&mut tx, 1, [DeckCmd::SetBeatHold(hold), DeckCmd::Seek(3.3), DeckCmd::Play, DeckCmd::SetSync(true)]);
            run_blocks(&mut c, 40);
            send(&mut tx, 1, cmds);
            run_blocks(&mut c, 47);
            send(&mut tx, 1, [end]);
            run_blocks(&mut c, 5);
            assert!(c.decks[1].sync);
            phase_apart(&c, 0, 1, 124.0 / 60.0)
        };
        let hand = || [DeckCmd::ScratchTouch(true), DeckCmd::ScratchMove(0.21)];
        let nudge = || [DeckCmd::SetBend(0.02), DeckCmd::SetBend(0.17)];
        assert!(after(true, hand(), DeckCmd::ScratchTouch(false)) < 0.001);
        assert!(after(true, nudge(), DeckCmd::SetBend(0.0)) < 0.001);
        assert!(after(false, hand(), DeckCmd::ScratchTouch(false)) > 0.01);
        assert!(after(false, nudge(), DeckCmd::SetBend(0.0)) > 0.01);
    }

    #[test]
    fn a_hand_or_a_nudge_in_a_loop_ends_in_phase_and_in_the_loop() {
        // How far apart the beats are, in a loop of `lap` beats: what it is
        // off by whole laps cannot be heard.
        let apart = |c: &Core, lap: f64| {
            let d = (beat_of(c, 0) - beat_of(c, 1)).rem_euclid(lap.min(1.0));
            d.min(lap.min(1.0) - d) * 60.0 / 124.0
        };
        let hand = |by: f64| ([DeckCmd::ScratchTouch(true), DeckCmd::ScratchMove(by)], DeckCmd::ScratchTouch(false));
        let nudge = |by: f64| ([DeckCmd::SetBend(by), DeckCmd::SetBend(by)], DeckCmd::SetBend(0.0));
        let start = |what: &str, lap: f64| match what {
            "loop" => DeckCmd::AutoLoop(lap),
            "roll" => DeckCmd::LoopRoll(lap),
            _ => DeckCmd::Slice(5, lap),
        };
        for what in ["loop", "roll", "slice"] {
            for lap in [0.25, 0.5, 1.0, 4.0] {
                for slip in [false, true] {
                    for k in 0..24 {
                        let (cmds, end) = match k % 4 {
                            0 => nudge(0.1),
                            1 => nudge(-0.1),
                            2 => hand(0.13),
                            _ => hand(-0.21),
                        };
                        let case = format!("{what} of {lap}, slip {slip}, try {k}");
                        let (mut c, mut tx, _g) = core();
                        load(&mut tx, 0, 124.0);
                        load(&mut tx, 1, 120.0);
                        send(&mut tx, 0, [DeckCmd::Play]);
                        send(&mut tx, 1, [DeckCmd::SetBeatHold(true), DeckCmd::SetSlip(slip), DeckCmd::Seek(3.3), DeckCmd::Play, DeckCmd::SetSync(true)]);
                        run_blocks(&mut c, 40 + k);
                        send(&mut tx, 1, [start(what, lap)]);
                        run_blocks(&mut c, 30 + 3 * k);
                        assert!(apart(&c, lap) < 0.001, "{case}: {} s apart to begin with", apart(&c, lap));
                        send(&mut tx, 1, cmds);
                        run_blocks(&mut c, 47);
                        send(&mut tx, 1, [end]);
                        for _ in 0..60 {
                            run_blocks(&mut c, 1);
                            let ((a, b), p) = (c.decks[1].active_loop().unwrap(), c.decks[1].pos_secs() * 48000.0);
                            assert!((a - 1.0..b).contains(&p), "{case}: at {p}, out of {a}..{b}");
                            assert!(apart(&c, lap) < 0.001, "{case}: {} s apart", apart(&c, lap));
                        }
                        // And the track under a roll is in phase too.
                        send(&mut tx, 1, [DeckCmd::LoopRollEnd]);
                        run_blocks(&mut c, 1);
                        assert!(what == "loop" || apart(&c, 1.0) < 0.001, "{case}, let go of: {} s apart", apart(&c, 1.0));
                    }
                }
            }
        }
    }

    #[test]
    fn a_leader_in_a_short_loop_keeps_its_beat() {
        // The last one is followed at half its tempo: every other beat of it.
        for (what, lap, m) in [("loop", 0.5, 1.0), ("roll", 0.25, 1.0), ("half", 1.0, 0.5)] {
            let start = || if what == "roll" { DeckCmd::LoopRoll(lap) } else { DeckCmd::AutoLoop(lap) };
            for k in 0..12 {
                let place = |nudged: bool| {
                    let (mut c, mut tx, _g) = core();
                    load(&mut tx, 0, 124.0);
                    load(&mut tx, 1, 120.0 * m);
                    send(&mut tx, 0, [DeckCmd::Play]);
                    send(&mut tx, 1, [DeckCmd::SetBeatHold(true), DeckCmd::Play, DeckCmd::SetSync(true)]);
                    run_blocks(&mut c, 20);
                    send(&mut tx, 0, [start()]);
                    run_blocks(&mut c, 40 + 5 * k);
                    if nudged {
                        send(&mut tx, 1, [DeckCmd::SetBend(0.1), DeckCmd::SetBend(0.0)]);
                    }
                    run_blocks(&mut c, 5);
                    c.decks[1].pos_secs()
                };
                let moved = place(true) - place(false);
                assert!(moved.abs() < 0.001, "{what}, try {k}: a deck in phase was moved by {moved} s");
            }
        }
    }

    #[test]
    fn a_clone_plays_the_same_from_the_same_place() {
        let (mut c, mut tx, mut g) = core();
        load(&mut tx, 1, 90.0);
        run_blocks(&mut c, 1);
        while g.pop().is_ok() {}
        let tune: Vec<f32> = (0..48000 * 20).flat_map(|i| [(i as f32 * 0.03).sin() * 0.4; 2]).collect();
        let t = Arc::new(Track::new(48000, tune));
        let grid = Some(Box::new(Beatgrid::new(120.0, 0.1)));
        send(&mut tx, 0, [
            DeckCmd::Load(t.clone()),
            DeckCmd::SetBeatgrid { track_id: t.id, grid, auto_cue: None },
            DeckCmd::SetTempo(0.04),
            DeckCmd::Seek(2.0),
            DeckCmd::HotCue(2),
            DeckCmd::Seek(3.3),
            DeckCmd::Play,
        ]);
        send(&mut tx, 1, [DeckCmd::SetVolume(0.5), DeckCmd::SetPfl(true), DeckCmd::SetNoReverse(true)]);
        run_blocks(&mut c, 30);
        while g.pop().is_ok() {}
        tx.push(Command::CloneDeck { from: 0, to: 1 }).ok();
        c.process(&mut vec![0.0; 512]);
        assert!(matches!(g.pop(), Ok(Garbage::Track(_))), "the track it held goes out to be freed");
        let (a, b) = (c.deck_bufs[0][0].abs(), c.deck_bufs[1][0].abs());
        assert!(a > 0.1 && b < 0.01, "starts without a click: {b}, the other is at {a}");
        let same = |c: &Core, from: usize| {
            c.deck_bufs[0][from * 2..].iter().zip(&c.deck_bufs[1][from * 2..]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max)
        };
        // Fades in, then plays the very same. (The channel's filters ring on
        // for a moment from the silence before.)
        for i in 0..400 {
            assert!((c.decks[0].pos_secs() - c.decks[1].pos_secs()).abs() < 1e-9);
            c.process(&mut vec![0.0; 512]);
            assert!(i < 20 || same(&c, 0) < 1e-4, "block {i}: {}", same(&c, 0));
        }
        let snap = c.shared.snapshot();
        let (a, b) = (&snap.decks[0], &snap.decks[1]);
        assert_eq!((a.track_id, &a.hot_cues, a.bpm), (b.track_id, &b.hot_cues, b.bpm));
        assert!(b.sync && !a.sync && b.playing && (a.tempo - b.tempo).abs() < 1e-9);
        assert!(b.pfl && !a.pfl && b.no_reverse && !a.no_reverse && c.decks[1].volume == 0.5, "the channel stays its own");

        // In a roll: from where the track itself is, without the roll.
        send(&mut tx, 0, [DeckCmd::LoopRoll(0.25)]);
        run_blocks(&mut c, 20);
        tx.push(Command::CloneDeck { from: 0, to: 1 }).ok();
        run_blocks(&mut c, 1);
        let snap = c.shared.snapshot();
        let under = snap.decks[0].slip_position.unwrap();
        assert!((snap.decks[1].position - under).abs() < 1e-6, "{} vs {under}", snap.decks[1].position);
        assert!(snap.decks[1].loop_.is_none() && snap.decks[1].roll.is_none());
        send(&mut tx, 0, [DeckCmd::LoopRollEnd]);
        // In a loop: in the same one.
        send(&mut tx, 0, [DeckCmd::AutoLoop(2.0)]);
        run_blocks(&mut c, 20);
        tx.push(Command::CloneDeck { from: 0, to: 1 }).ok();
        run_blocks(&mut c, 100);
        assert_eq!(c.decks[0].active_loop(), c.decks[1].active_loop());
        assert!(c.decks[0].active_loop().is_some() && (c.decks[0].pos_secs() - c.decks[1].pos_secs()).abs() < 1e-6);
        // From a deck that stands: it stands too.
        send(&mut tx, 0, [DeckCmd::Pause]);
        tx.push(Command::CloneDeck { from: 0, to: 1 }).ok();
        run_blocks(&mut c, 1);
        assert!(!c.decks[1].playing && !c.decks[1].sync && c.decks[0].pos_secs() == c.decks[1].pos_secs());

        // Nothing to copy, itself, or no such deck: nothing happens.
        for (from, to) in [(2, 1), (1, 1), (0, 9), (9, 0)] {
            tx.push(Command::CloneDeck { from, to }).ok();
        }
        run_blocks(&mut c, 1);
        assert!(c.decks[0].has_track() && c.decks[1].has_track());
    }

    #[test]
    fn a_clone_keeps_its_tempo_beside_a_third_deck() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 100.0);
        load(&mut tx, 2, 120.0);
        send(&mut tx, 0, [DeckCmd::Play]);
        send(&mut tx, 2, [DeckCmd::SetTempo(0.05), DeckCmd::Play]);
        run_blocks(&mut c, 10);
        tx.push(Command::CloneDeck { from: 2, to: 1 }).ok();
        run_blocks(&mut c, 200);
        assert!((c.decks[1].tempo - 0.05).abs() < 1e-9 && !c.decks[1].sync, "not pulled to deck A");
        assert!((c.decks[1].pos_secs() - c.decks[2].pos_secs()).abs() < 1e-9);
    }

    #[test]
    fn a_clone_and_a_new_track_in_one_block_free_nothing_there() {
        use crate::command::Censor;
        let (mut c, mut tx, mut g) = core();
        let track = |k: f32| Arc::new(Track::new(48000, (0..48000).flat_map(|i| [(i as f32 * k).sin() * 0.3; 2]).collect()));
        let (a, b) = (track(0.05), track(0.02));
        let stems = |t: &Track| Arc::new(crate::stems::separate(t, 2, &crate::stems::Job::default()).unwrap());
        let quiet = |t: &Track| Some(Arc::new(Censor { track_id: t.id, zones: vec![(0.1, 0.2)], voice: true }));
        let (pa, pb) = (stems(&a), stems(&b));
        let gone = [Arc::downgrade(&pa), Arc::downgrade(&pb)];
        let tracks = [Arc::downgrade(&a), Arc::downgrade(&b)];
        send(&mut tx, 0, [DeckCmd::SetCensor(quiet(&a)), DeckCmd::Load(a), DeckCmd::SetStems(pa)]);
        send(&mut tx, 1, [DeckCmd::SetCensor(quiet(&b)), DeckCmd::Load(b), DeckCmd::SetStems(pb)]);
        run_blocks(&mut c, 1);
        while g.pop().is_ok() {}
        tx.push(Command::CloneDeck { from: 0, to: 1 }).ok();
        send(&mut tx, 1, [scratch(1, 0.5), DeckCmd::Unload]);
        send(&mut tx, 0, [scratch(1, 0.5), DeckCmd::Unload]);
        run_blocks(&mut c, 1);
        assert!(gone.iter().all(|p| p.strong_count() > 0) && tracks.iter().all(|p| p.strong_count() > 0), "freed in the callback");
        let mut boxes = 0;
        while let Ok(x) = g.pop() {
            boxes += matches!(x, Garbage::Scratch(_)) as usize;
        }
        assert_eq!(boxes, 2);
        assert!(gone.iter().all(|p| p.strong_count() == 0) && tracks.iter().all(|p| p.strong_count() == 0));
    }

    #[test]
    fn a_scratch_keeps_the_sandbox_off_and_stays_in_the_rehearsal() {
        let (mut c, mut tx, _g) = sandbox_core();
        sandbox_run(&mut c, 2);
        send(&mut tx, 0, [scratch(1, 0.5), DeckCmd::SetNoReverse(true)]);
        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        sandbox_run(&mut c, 1);
        assert!(c.shared.snapshot().sandbox.is_none(), "the audience hears the scratch");
        send(&mut tx, 0, [DeckCmd::ScratchStop]);
        sandbox_run(&mut c, 1);
        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        send(&mut tx, 0, [scratch(2, 0.5), DeckCmd::SetBeatHold(true)]);
        sandbox_run(&mut c, 1);
        let snap = c.shared.snapshot();
        assert!(snap.sandbox.is_some() && snap.decks[0].scratch.is_some() && snap.decks[0].no_reverse);
        assert!(snap.heard()[0].scratch.is_none());
        tx.push(Command::Mixer(MixerCmd::Sandbox(false))).ok();
        sandbox_run(&mut c, 1);
        let d = c.shared.snapshot().decks[0].clone();
        assert!(d.scratch.is_none() && d.no_reverse && d.beat_hold, "the helpers stay as the window has them");
    }

    /// A phrase of `secs` at `level`, to be said.
    fn say(tx: &mut rtrb::Producer<Command>, level: f32, secs: f64, phones: bool, over: Over) -> u64 {
        let sample = Arc::new(Track::new(48000, vec![level; (secs * 48000.0) as usize * 2]));
        let id = sample.id;
        tx.push(Command::Announce(AnnounceCmd::Play { sample, phones, over, duck: 0.25, volume: 1.0 })).ok();
        id
    }

    /// `secs` of output, one channel of `ch`.
    fn listen(c: &mut Core, secs: f64, ch: usize, of: usize) -> Vec<f32> {
        let mut out = vec![0.0; (secs * 48000.0) as usize * of];
        c.process(&mut out);
        out.chunks_exact(of).map(|f| f[ch]).collect()
    }

    fn steepest(x: &[f32]) -> f32 {
        x.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }

    #[test]
    fn music_makes_way_for_an_announcement() {
        let (mut c, mut tx, mut g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let full = *listen(&mut c, 0.5, 0, 2).last().unwrap();
        assert!((full - 0.08).abs() < 1e-3, "0.1 at the master volume: {full}");
        // Nothing but silence is said: how the music goes is heard alone.
        let id = say(&mut tx, 0.0, 1.0, false, Over::Duck);
        let mut x = listen(&mut c, 0.16, 0, 2);
        assert!((x.last().unwrap() - full * 0.25).abs() < 1e-4, "down in time: {}", x.last().unwrap());
        let snap = c.shared.snapshot().announce;
        assert!(snap.playing && !snap.phones && (snap.progress - 0.16).abs() < 0.02, "{snap:?}");
        x.extend(listen(&mut c, 0.8, 0, 2));
        assert!((x.last().unwrap() - full * 0.25).abs() < 1e-4, "and stays there");
        x.extend(listen(&mut c, 0.54, 0, 2));
        assert!((x.last().unwrap() - full).abs() < 1e-4, "back after it: {}", x.last().unwrap());
        assert!(steepest(&x) < 0.001, "smoothly: {}", steepest(&x));
        assert_eq!(c.shared.snapshot().announce, Default::default());
        assert!(std::iter::from_fn(|| g.pop().ok()).any(|x| matches!(x, Garbage::Track(t) if t.id == id)), "freed off the audio thread");

        // Said for real, it is in the master and in the recording of it.
        let (rtx, mut rrx) = rtrb::RingBuffer::<f32>::new(1 << 17);
        tx.push(Command::Record(Some(rtx))).ok();
        say(&mut tx, 0.5, 1.0, false, Over::Duck);
        let y = listen(&mut c, 0.3, 0, 2);
        assert!((y.last().unwrap() - 0.8 * (0.5 + 0.1 * 0.25)).abs() < 1e-3, "{}", y.last().unwrap());
        let taken: Vec<f32> = (0..y.len()).map(|_| (rrx.pop().unwrap(), rrx.pop().unwrap()).0).collect();
        assert_eq!(taken, y);
        // Its own volume (a fader's), and none of it once stopped.
        tx.push(Command::Announce(AnnounceCmd::Volume(0.5))).ok();
        let y = listen(&mut c, 0.1, 0, 2);
        assert!((y.last().unwrap() - 0.8 * (0.5 * 0.25 + 0.1 * 0.25)).abs() < 1e-3, "{}", y.last().unwrap());
        tx.push(Command::Announce(AnnounceCmd::Stop)).ok();
        let y = listen(&mut c, 0.5, 0, 2);
        assert!((y.last().unwrap() - full).abs() < 1e-4 && steepest(&y) < 0.002);
        // «As it is»: nothing makes way.
        say(&mut tx, 0.0, 0.3, false, Over::None);
        assert!(listen(&mut c, 0.3, 0, 2).iter().all(|v| (v - full).abs() < 1e-4));
    }

    #[test]
    fn an_announcement_can_be_heard_in_the_headphones_first() {
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::MasterHeadphones);
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let full = *listen(&mut c, 0.5, 0, 4).last().unwrap();
        say(&mut tx, 0.4, 1.0, true, Over::Duck);
        let mut out = vec![0.0; 48000 / 4 * 4];
        c.process(&mut out);
        for f in out.chunks_exact(4) {
            assert!((f[0] - full).abs() < 1e-4, "the hall hears none of it: {}", f[0]);
            assert!((f[2] - 0.4 * 0.8).abs() < 1e-3, "the headphones do: {}", f[2]);
        }
        let snap = c.shared.snapshot().announce;
        assert!(snap.playing && snap.phones);
    }

    /// 440 Hz in the middle (a voice, to the stems) over a 55 Hz bass.
    fn voice_and_bass(c: &mut Core, tx: &mut rtrb::Producer<Command>, split: bool) {
        use std::f64::consts::TAU;
        let tune = |i: usize| (0.2 * (TAU * 440.0 * i as f64 / 48000.0).sin() + 0.3 * (TAU * 55.0 * i as f64 / 48000.0).sin()) as f32;
        let t = Arc::new(Track::new(48000, (0..48000 * 5).flat_map(|i| [tune(i); 2]).collect()));
        tx.push(Command::Deck(0, DeckCmd::Load(t.clone()))).ok();
        if split {
            tx.push(Command::Deck(0, DeckCmd::SetStems(Arc::new(crate::stems::separate(&t, 2, &crate::stems::Job::default()).unwrap())))).ok();
        }
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        listen(c, 1.0, 0, c.channels);
    }

    /// How much of `freq` there is (a whole number of its periods).
    fn tone(x: &[f32], freq: f64) -> f64 {
        let n = ((x.len() as f64 * freq / 48000.0).floor() * 48000.0 / freq) as usize;
        let w = std::f64::consts::TAU * freq / 48000.0;
        let (s, c) = x[..n].iter().enumerate().fold((0.0, 0.0), |(s, c), (i, &v)| (s + v as f64 * (w * i as f64).sin(), c + v as f64 * (w * i as f64).cos()));
        2.0 * s.hypot(c) / n as f64
    }

    #[test]
    fn only_the_voice_makes_way_when_the_track_is_split() {
        let (mut c, mut tx, _g) = core();
        voice_and_bass(&mut c, &mut tx, true);
        let before = listen(&mut c, 0.4, 0, 2);
        say(&mut tx, 0.0, 1.0, false, Over::Voice);
        let turn = listen(&mut c, 0.2, 0, 2);
        let under = listen(&mut c, 0.4, 0, 2);
        assert!(tone(&under, 440.0) < 0.15 * tone(&before, 440.0), "{} of {}", tone(&under, 440.0), tone(&before, 440.0));
        assert!(tone(&under, 55.0) > 0.9 * tone(&before, 55.0), "the bass plays on");
        assert!(steepest(&turn) < 0.03, "no click: {}", steepest(&turn));
        listen(&mut c, 0.5, 0, 2);
        assert!(tone(&listen(&mut c, 0.4, 0, 2), 440.0) > 0.9 * tone(&before, 440.0), "and the voice is back");
        // The levels the window shows are still the DJ's.
        assert_eq!(c.shared.snapshot().decks[0].stem_gains, crate::stems::ALL_ON);

        // Beside a track that is not split, all of the music goes down; one
        // nobody hears does not matter.
        load(&mut tx, 1, 120.0);
        tx.push(Command::Deck(1, DeckCmd::SetVolume(0.0))).ok();
        tx.push(Command::Deck(1, DeckCmd::Play)).ok();
        listen(&mut c, 0.1, 0, 2);
        say(&mut tx, 0.0, 1.5, false, Over::Voice);
        listen(&mut c, 0.2, 0, 2);
        assert!(tone(&listen(&mut c, 0.2, 0, 2), 55.0) > 0.9 * tone(&before, 55.0));
        tx.push(Command::Deck(1, DeckCmd::SetVolume(1.0))).ok();
        listen(&mut c, 0.2, 0, 2);
        let both = listen(&mut c, 0.2, 0, 2);
        assert!((tone(&both, 55.0) / tone(&before, 55.0) - 0.25).abs() < 0.05, "{}", tone(&both, 55.0) / tone(&before, 55.0));
        // (The voice stays out of what is said.)
        assert!(tone(&both, 440.0) < 0.05 * tone(&before, 440.0), "{}", tone(&both, 440.0) / tone(&before, 440.0));

        // Not split at all: quieter.
        let (mut c, mut tx, _g) = core();
        voice_and_bass(&mut c, &mut tx, false);
        say(&mut tx, 0.0, 1.0, false, Over::Voice);
        listen(&mut c, 0.2, 0, 2);
        let under = listen(&mut c, 0.4, 0, 2);
        assert!((tone(&under, 440.0) / tone(&before, 440.0) - 0.25).abs() < 0.03 && (tone(&under, 55.0) / tone(&before, 55.0) - 0.25).abs() < 0.03);
    }

    #[test]
    fn the_voice_goes_without_a_click_under_key_lock_too() {
        for tempo in [0.0, 0.03, -0.05] {
            let (mut c, mut tx, _g) = core();
            tx.push(Command::Deck(0, DeckCmd::SetKeyLock(true))).ok();
            tx.push(Command::Deck(0, DeckCmd::SetTempo(tempo))).ok();
            voice_and_bass(&mut c, &mut tx, true);
            let before = listen(&mut c, 0.4, 0, 2);
            say(&mut tx, 0.0, 0.8, false, Over::Voice);
            let mut x = listen(&mut c, 0.3, 0, 2);
            let under = listen(&mut c, 0.4, 0, 2);
            assert!(tone(&under, 440.0) < 0.15 * tone(&before, 440.0), "{tempo}: {} of {}", tone(&under, 440.0), tone(&before, 440.0));
            x.extend(under);
            x.extend(listen(&mut c, 0.4, 0, 2));
            assert!(tone(&listen(&mut c, 0.4, 0, 2), 440.0) > 0.9 * tone(&before, 440.0), "{tempo}: the voice is back");
            assert!(steepest(&x) < 0.03, "{tempo}: a click: {}, the music alone {}", steepest(&x), steepest(&before));
        }
    }

    #[test]
    fn sound_with_no_voice_to_lose_goes_quieter() {
        // A sample (a level, told from the tones by the mean), alone and
        // beside a track that is split.
        for beside in [false, true] {
            let (mut c, mut tx, _g) = core();
            if beside {
                voice_and_bass(&mut c, &mut tx, true);
            }
            let t = Arc::new(Track::new(48000, vec![0.3; 48000 * 2 * 3]));
            tx.push(Command::Sampler(SamplerCmd::Load { pad: 0, sample: Some(t), settings: PadSettings::default() })).ok();
            tx.push(Command::Sampler(SamplerCmd::PadDown(0))).ok();
            listen(&mut c, 0.2, 0, 2);
            let mean = |x: &[f32]| x.iter().sum::<f32>() / x.len() as f32;
            let before = mean(&listen(&mut c, 0.2, 0, 2));
            assert!(before > 0.1, "it plays: {before}");
            say(&mut tx, 0.0, 1.0, false, Over::Voice);
            listen(&mut c, 0.2, 0, 2);
            let under = mean(&listen(&mut c, 0.2, 0, 2));
            assert!((under / before - 0.25).abs() < 0.02, "{under} of {before}, a track beside it: {beside}");
            // Turned down to nothing, it is in nobody's way.
            if beside {
                tx.push(Command::Sampler(SamplerCmd::Volume(0.0))).ok();
                listen(&mut c, 0.45, 0, 2);
                let bass = tone(&listen(&mut c, 0.1, 0, 2), 55.0);
                assert!((bass / 0.24 - 1.0).abs() < 0.1, "the bass plays on: {bass}");
            }
        }
    }

    #[test]
    fn a_track_under_the_hand_makes_way_as_a_playing_one() {
        // Not split into stems, on a deck that is stopped.
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Seek(2.0))).ok();
        tx.push(Command::Deck(0, DeckCmd::ScratchTouch(true))).ok();
        let mut scratched = |c: &mut Core, said: bool| {
            if said {
                say(&mut tx, 0.0, 1.0, false, Over::Voice);
            }
            let mut last = 0.0;
            for _ in 0..30 {
                tx.push(Command::Deck(0, DeckCmd::ScratchMove(0.01))).ok();
                last = *listen(c, 0.01, 0, 2).last().unwrap();
            }
            last
        };
        let before = scratched(&mut c, false);
        assert!((before - 0.08).abs() < 1e-3, "it is heard: {before}");
        let under = scratched(&mut c, true);
        assert!((under / before - 0.25).abs() < 0.01, "{under} of {before}");
    }

    #[test]
    fn the_cue_keeps_its_voice() {
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::MasterHeadphones);
        tx.push(Command::Deck(0, DeckCmd::SetVolume(0.0))).ok();
        tx.push(Command::Deck(0, DeckCmd::SetPfl(true))).ok();
        voice_and_bass(&mut c, &mut tx, true);
        let before = tone(&listen(&mut c, 0.4, 2, 4), 440.0);
        assert!(before > 0.1);
        say(&mut tx, 0.0, 1.0, false, Over::Voice);
        listen(&mut c, 0.2, 2, 4);
        let under = tone(&listen(&mut c, 0.2, 2, 4), 440.0);
        assert!((under / before - 1.0).abs() < 0.03, "{under} of {before}");
        // Brought into the hall meanwhile, it loses it.
        tx.push(Command::Deck(0, DeckCmd::SetVolume(1.0))).ok();
        listen(&mut c, 0.1, 0, 4);
        let hall = tone(&listen(&mut c, 0.2, 0, 4), 440.0);
        assert!(hall < 0.15 * before, "{hall} of {before}");
    }

    #[test]
    fn an_announcement_in_the_sandbox_is_for_the_hall() {
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::MasterHeadphones);
        voice_and_bass(&mut c, &mut tx, true);
        tx.push(Command::Mixer(MixerCmd::Sandbox(true))).ok();
        let both = |c: &mut Core, secs: f64| {
            let mut out = vec![0.0; (secs * 48000.0) as usize * 4];
            c.process(&mut out);
            let ch = |k: usize| out.chunks_exact(4).map(|f| f[k]).collect::<Vec<f32>>();
            (ch(0), ch(2))
        };
        let (hall, phones) = both(&mut c, 0.4);
        assert!(c.shared.snapshot().sandbox.is_some());
        // Quieter in the hall; the rehearsal goes on as it was.
        say(&mut tx, 0.2, 1.0, false, Over::Duck);
        both(&mut c, 0.2);
        let (h, p) = both(&mut c, 0.4);
        assert!((tone(&h, 55.0) / tone(&hall, 55.0) - 0.25).abs() < 0.03);
        assert!((h.iter().sum::<f32>() / h.len() as f32 - 0.16).abs() < 0.01, "the hall hears what is said");
        assert!((tone(&p, 55.0) / tone(&phones, 55.0) - 1.0).abs() < 0.03 && (tone(&p, 440.0) / tone(&phones, 440.0) - 1.0).abs() < 0.03);
        assert!((p.iter().sum::<f32>() / p.len() as f32).abs() < 0.01, "the headphones do not");
        // Without its voice, the same.
        tx.push(Command::Announce(AnnounceCmd::Stop)).ok();
        both(&mut c, 0.5);
        say(&mut tx, 0.0, 1.0, false, Over::Voice);
        both(&mut c, 0.2);
        let (h, p) = both(&mut c, 0.4);
        assert!(tone(&h, 440.0) < 0.15 * tone(&hall, 440.0) && tone(&h, 55.0) > 0.9 * tone(&hall, 55.0));
        assert!((tone(&p, 440.0) / tone(&phones, 440.0) - 1.0).abs() < 0.03);
    }

    #[test]
    fn an_external_mixer_gets_the_announcement_on_the_first_pair() {
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::ExternalMixer);
        for d in 0..2 {
            load(&mut tx, d, 120.0);
            // (The program's faders are not in use there.)
            tx.push(Command::Deck(d, DeckCmd::SetVolume(0.0))).ok();
            tx.push(Command::Deck(d, DeckCmd::Play)).ok();
        }
        listen(&mut c, 0.3, 0, 4);
        say(&mut tx, 0.4, 1.0, false, Over::Duck);
        let mut out = vec![0.0; 48000 / 5 * 4];
        c.process(&mut out);
        let f = &out[out.len() - 4..];
        assert!((f[0] - 0.425).abs() < 1e-3 && (f[1] - 0.425).abs() < 1e-3, "deck A and what is said: {f:?}");
        assert!((f[2] - 0.025).abs() < 1e-3 && (f[3] - 0.025).abs() < 1e-3, "deck B, quieter: {f:?}");
        // A track with no stems counts here whatever our faders say.
        tx.push(Command::Announce(AnnounceCmd::Stop)).ok();
        listen(&mut c, 0.5, 0, 4);
        say(&mut tx, 0.0, 1.0, false, Over::Voice);
        assert!((listen(&mut c, 0.2, 2, 4).last().unwrap() - 0.025).abs() < 1e-3);
    }

    #[test]
    fn an_external_mixer_hears_no_clipping_under_an_announcement() {
        use std::f64::consts::TAU;
        let sine = |hz: f64, level: f64, secs: usize| {
            let v = (0..48000 * secs).flat_map(|i| [((TAU * hz * i as f64 / 48000.0).sin() * level) as f32; 2]).collect();
            Arc::new(Track::new(48000, v))
        };
        let (mut c, mut tx, _g) = core();
        c.set_format(48000.0, 4);
        c.set_routing(Routing::ExternalMixer);
        tx.push(Command::Deck(0, DeckCmd::Load(sine(100.0, 0.9, 6)))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let before = listen(&mut c, 0.5, 0, 4);
        let peak = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!((peak(&before) - 0.9).abs() < 0.01);
        tx.push(Command::Announce(AnnounceCmd::Play { sample: sine(330.0, 0.62, 1), phones: false, over: Over::None, duck: 0.25, volume: 1.0 })).ok();
        let x = listen(&mut c, 1.0, 0, 4);
        assert!(peak(&x) < 0.98, "{}", peak(&x));
        // Held down, not cut off: the two tones, and next to nothing else.
        let x = &x[24000..];
        let (music, said) = (tone(x, 100.0), tone(x, 330.0));
        assert!((said / music - 0.62 / 0.9).abs() < 0.02 && music > 0.5, "{music} {said}");
        for other in [230.0, 430.0, 560.0, 760.0] {
            assert!(tone(x, other) < 0.01, "{other} Hz: {}", tone(x, other));
        }
        // After it, deck A goes out as it is again.
        listen(&mut c, 1.5, 0, 4);
        let out = listen(&mut c, 0.5, 0, 4);
        assert!((peak(&out) - 0.9).abs() < 0.01, "{}", peak(&out));
    }

    #[test]
    fn announcements_leave_the_audio_thread_to_be_freed() {
        let (mut c, mut tx, mut g) = core();
        // Three in one block, a stop, and one that runs out.
        let mut ids: Vec<u64> = (0..3).map(|_| say(&mut tx, 0.1, 1.0, false, Over::Duck)).collect();
        c.process(&mut vec![0.0; 512]);
        tx.push(Command::Announce(AnnounceCmd::Stop)).ok();
        listen(&mut c, 0.02, 0, 2);
        ids.push(say(&mut tx, 0.1, 0.05, false, Over::Duck));
        // (Nor does an empty one stay.)
        listen(&mut c, 0.1, 0, 2);
        ids.push(say(&mut tx, 0.1, 0.0, false, Over::Duck));
        listen(&mut c, 0.01, 0, 2);
        let mut freed: Vec<u64> = std::iter::from_fn(|| g.pop().ok()).filter_map(|x| if let Garbage::Track(t) = x { Some(t.id) } else { None }).collect();
        freed.sort_unstable();
        assert_eq!(freed, ids);
        assert!(!c.shared.snapshot().announce.playing);
    }

    #[test]
    fn capture_takes_whole_beats_from_the_next_beat() {
        let (mut c, mut tx, _g) = core();
        load(&mut tx, 0, 120.0);
        tx.push(Command::Deck(0, DeckCmd::Seek(0.3))).ok();
        tx.push(Command::Deck(0, DeckCmd::Play)).ok();
        let mut out = vec![0.0; 512];
        c.process(&mut out);
        let (ptx, mut tap) = crate::engine::RecordTap::pair(48000 * 2 * 4);
        tx.push(Command::Capture(Some((ptx, 2.0)))).ok();
        let mut got = Vec::new();
        let mut waited = 0;
        while !tap.closed() && waited < 400 {
            c.process(&mut out);
            waited += 1;
            tap.drain(&mut got, usize::MAX);
        }
        tap.drain(&mut got, usize::MAX);
        assert!(tap.closed(), "the capture ends by itself");
        assert_eq!(got.len() / 2, 48000, "two beats at 120 BPM");
        // It started on beat 1 (0.5 s into the track, 0.2 s after we asked).
        let p = c.decks[0].pos_secs();
        assert!((p - 1.5).abs() < 0.02, "ended on beat 3: {p}");
    }

    #[test]
    fn multiplier_prefers_small_change() {
        assert_eq!(Core::multiplier(87.0, 174.0), 0.5);
        assert_eq!(Core::multiplier(174.0, 87.0), 2.0);
        assert_eq!(Core::multiplier(126.0, 128.0), 1.0);
    }
}
