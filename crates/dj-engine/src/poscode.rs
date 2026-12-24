//! Where on a control record the needle is.
//!
//! Besides turning, the circle a control record draws ([`crate::timecode`])
//! can carry one bit a cycle: how far out it goes. The bits run by a linear
//! feedback register, where some twenty of them in a row occur once on the
//! whole record, so a few hundredths of a second tell the place; from there
//! on cycles are only counted, both ways, and the bits checked.
//!
//! Our own signal is described here in full ([`write_signal`] makes a file
//! of it). For other records no format is known to the program: [`learn`]
//! finds the register out from what a record plays, if it has one.

use std::f64::consts::{PI, TAU};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::encode;
use crate::timecode::{Decoder, TONE_1K};

/// The law a record's places are coded by: a register of the last `bits`
/// bits, the oldest lowest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Code {
    pub bits: u8,
    /// The bits of the register whose parity is the next bit (the oldest is
    /// always among them).
    pub taps: u32,
    /// The register where the record starts: cycle 0 has its oldest bit.
    pub origin: u32,
    /// What about the circle carries the bit: 0 its radius; 1 … 4 how far
    /// out it is at one of its four quarters (see [`Reader`]).
    pub feature: u8,
    /// The further out, the zero.
    pub invert: bool,
}

/// Cycles of our own record before a track's start: the needle finds its
/// place there.
pub const OWN_LEAD: u32 = 2000;

impl Code {
    /// Our own record: x²⁰ + x³ + 1, which comes round after 17 minutes.
    pub const fn own() -> Code {
        Code { bits: 20, taps: 0b1001, origin: 0xA6C75, feature: 0, invert: false }
    }

    pub fn valid(&self) -> bool {
        (12..=32).contains(&self.bits)
            && self.taps & 1 == 1
            && self.origin != 0
            && (self.taps | self.origin) & !self.mask() == 0
            && self.feature <= 4
    }

    fn mask(&self) -> u32 {
        u32::MAX >> (32 - self.bits)
    }

    /// The register one cycle on.
    fn fwd(&self, s: u32) -> u32 {
        (s >> 1) | (((s & self.taps).count_ones() & 1) << (self.bits - 1))
    }

    /// The register one cycle back.
    fn back(&self, s: u32) -> u32 {
        let newest = (s >> (self.bits - 1)) & 1;
        let r = (s << 1) & self.mask();
        r | (newest ^ ((r & self.taps & !1).count_ones() & 1))
    }

    /// It comes round only after more than `cycles`.
    fn longer_than(&self, cycles: u32) -> bool {
        let mut s = self.origin;
        (0..cycles).all(|_| {
            s = self.fwd(s);
            s != self.origin
        })
    }
}

/// Every this many cycles the finder knows the register; in between it
/// steps there.
const STRIDE: u32 = 64;

/// From a register to its place on the record.
pub(crate) struct Finder {
    code: Code,
    /// (register, cycle), by register.
    known: Vec<(u32, i32)>,
}

impl Finder {
    /// For the cycles from `before` ahead of the record's start to `cycles`
    /// after it.
    pub fn new(code: Code, before: u32, cycles: u32) -> Finder {
        let first = (0..before).fold(code.origin, |s, _| code.back(s));
        let mut known = Vec::with_capacity(((before + cycles) / STRIDE + 2) as usize);
        let mut s = first;
        for k in 0..=before + cycles {
            if k % STRIDE == 0 || k == before + cycles {
                known.push((s, k as i32 - before as i32));
            }
            s = code.fwd(s);
            if s == first {
                break;
            }
        }
        known.sort_unstable();
        Finder { code, known }
    }

    /// The cycle whose bit is the oldest in `s`.
    pub fn find(&self, mut s: u32) -> Option<i64> {
        for k in 0..STRIDE {
            if let Ok(i) = self.known.binary_search_by_key(&s, |x| x.0) {
                return Some(self.known[i].1 as i64 - k as i64);
            }
            s = self.code.fwd(s);
        }
        None
    }
}

/// How far past a cycle's end its number changes: noise there must not
/// count cycles that were not.
const HYSTERESIS: f64 = 0.12;
/// The followers of the bits' two levels give up this much of the gap
/// between them each cycle.
const LEAK: f64 = 0.03;
/// Levels closer together than this carry no bits (a plain tone).
const MIN_GAP: f64 = 0.02;
/// Cycles left out at first: until then the channels are not evened out.
const SETTLE: u8 = 3;
/// Cycles read without finding a place before they are taken to lie half a
/// turn away.
const OTHER_WAY_UP: u16 = 200;

/// The bit of one cycle, read as the point leaves it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cycle {
    n: i64,
    /// None: it cannot be told (the record turned back half way).
    bit: Option<bool>,
    /// It was left forward (1) or backward (-1).
    dir: i64,
}

/// Counts the circle's cycles and reads a bit from each.
///
/// The bit is in the mean of one feature over the middle of the cycle:
/// 0 — the radius; 1, 3 — the left channel's size at its two peaks;
/// 2, 4 — the right one's. The cycle is counted so that the feature is in
/// its middle.
pub(crate) struct Reader {
    feature: u8,
    /// The signal is upside down (a phono stage or a cable may do that): all
    /// of the cycle is half a turn away.
    flipped: bool,
    /// Turns since the start, unwrapped; its fraction is always the angle.
    turns: f64,
    running: bool,
    /// The cycle the point is in.
    n: i64,
    sum: f64,
    count: u32,
    /// The part of the cycle seen, 0 … 1.
    seen: (f64, f64),
    /// The levels of ones and zeros, as they come.
    levels: Option<(f64, f64)>,
    settle: u8,
}

impl Reader {
    pub fn new(feature: u8) -> Reader {
        Reader { feature, flipped: false, turns: 0.0, running: false, n: 0, sum: 0.0, count: 0, seen: (1.0, 0.0), levels: None, settle: SETTLE }
    }

    /// Where in the cycle the feature is, and how far around it to look.
    fn window(&self) -> (f64, f64) {
        let (centre, half) = match self.feature {
            0 => (0.5, 0.25),
            f => ((f - 1) as f64 * 0.25, 0.12),
        };
        (centre + if self.flipped { 0.5 } else { 0.0 }, half)
    }

    /// Where the point is, in cycles: cycle `n` goes from `n` to `n + 1`.
    fn at(&self) -> f64 {
        self.turns - self.window().0 + 0.5
    }

    /// The signal is gone; counting goes on from the same cycle later.
    pub fn lost(&mut self) {
        self.running = false;
        self.levels = None;
        self.start_cycle();
    }

    /// Read the cycle half a turn away from where it was read until now.
    fn flip(&mut self) {
        self.lost();
        self.flipped = !self.flipped;
    }

    fn start_cycle(&mut self) {
        (self.sum, self.count, self.seen) = (0.0, 0, (1.0, 0.0));
    }

    /// One sample of the evened-out circle; `turn`: its angle in turns.
    #[inline]
    pub fn feed(&mut self, l: f64, r: f64, turn: f64) -> Option<Cycle> {
        let half = self.window().1;
        let d = turn - self.turns;
        if !self.running {
            // (Within the cycle it was in when the signal went.)
            self.turns = self.turns.floor() + turn.rem_euclid(1.0);
            self.n = self.at().floor() as i64;
            self.running = true;
        } else {
            self.turns += d - d.round();
        }
        let mut at = self.at() - self.n as f64;
        let mut out = None;
        if !(-HYSTERESIS..1.0 + HYSTERESIS).contains(&at) {
            out = Some(Cycle { n: self.n, bit: self.bit(), dir: if at > 0.0 { 1 } else { -1 } });
            self.n = self.at().floor() as i64;
            at = self.at() - self.n as f64;
            self.start_cycle();
        }
        if (at - 0.5).abs() <= half {
            self.sum += match self.feature {
                0 => l.hypot(r),
                1 | 3 => l.abs(),
                _ => r.abs(),
            };
            self.count += 1;
        }
        self.seen = (self.seen.0.min(at), self.seen.1.max(at));
        out
    }

    /// The bit of the cycle just seen.
    fn bit(&mut self) -> Option<bool> {
        if self.count == 0 || self.seen.0 >= 0.4 || self.seen.1 <= 0.6 {
            return None;
        }
        if self.settle > 0 {
            self.settle -= 1;
            return None;
        }
        let x = self.sum / self.count as f64;
        let (hi, lo) = self.levels.unwrap_or((x, x));
        let gap = hi - lo;
        let (hi, lo) = (x.max(hi - gap * LEAK), x.min(lo + gap * LEAK));
        self.levels = Some((hi, lo));
        (hi - lo > hi * MIN_GAP).then_some(x > (hi + lo) / 2.0)
    }
}

/// Bits foretold right in a row before a place is believed.
const PROOF: u8 = 24;
/// The place is wrong when this many of the bits (averaged) do not fit.
const BAD: f32 = 0.25;
/// Cycles the misses are averaged over.
const BAD_CYCLES: f32 = 16.0;
/// A place this far (seconds) from the one counted to: the needle was put
/// down elsewhere.
const DROP_SECS: f64 = 0.25;

/// Follows the needle's place on a record with a code.
pub struct Tracker {
    finder: Arc<Finder>,
    reader: Reader,
    /// Cycles before the track's start, and how many go by in a second.
    lead: f64,
    tone: f64,
    /// The last bits read in one direction, how many there are, and how many
    /// more the register foretold.
    window: u32,
    have: u8,
    good: u8,
    last: Option<(i64, i64)>,
    /// From the reader's count of cycles to the record's, once found.
    offset: Option<i64>,
    /// The register at cycle `at` of the record.
    state: u32,
    at: i64,
    bad: f32,
    dropped: bool,
    /// Cycles read in vain before the first place was found.
    vain: u16,
}

impl Tracker {
    /// `tone`: the record's cycles in a second at normal speed; its track
    /// starts `lead` cycles in.
    pub(crate) fn new(finder: Arc<Finder>, lead: u32, tone: f64) -> Tracker {
        Tracker {
            reader: Reader::new(finder.code.feature),
            finder,
            lead: lead as f64,
            tone: tone.max(1.0),
            window: 0,
            have: 0,
            good: 0,
            last: None,
            offset: None,
            state: 0,
            at: 0,
            bad: 1.0,
            dropped: false,
            vain: 0,
        }
    }

    /// The signal is gone. The place stays, but is not trusted: the needle
    /// may come down anywhere.
    pub(crate) fn lost(&mut self) {
        self.reader.lost();
        self.last = None;
        self.bad = 1.0;
    }

    /// One sample of the evened-out circle.
    #[inline]
    pub(crate) fn feed(&mut self, l: f64, r: f64, turn: f64) {
        if let Some(c) = self.reader.feed(l, r, turn) {
            self.cycle(c);
        }
    }

    fn cycle(&mut self, c: Cycle) {
        let code = self.finder.code;
        let bit = c.bit.map(|b| b != code.invert);
        if let (Some(o), Some(b)) = (self.offset, bit) {
            let p = c.n + o;
            while self.at < p {
                self.state = code.fwd(self.state);
                self.at += 1;
            }
            while self.at > p {
                self.state = code.back(self.state);
                self.at -= 1;
            }
            let miss = (self.state & 1 == 1) != b;
            self.bad += (miss as u8 as f32 - self.bad) / BAD_CYCLES;
        }
        // Always reading anew, whatever is believed: bits next to each other
        // in one direction.
        if self.last != Some((c.n - c.dir, c.dir)) {
            self.have = 0;
        }
        self.last = Some((c.n, c.dir));
        let Some(b) = bit else {
            self.have = 0;
            return;
        };
        let b = b as u32;
        let top = code.bits - 1;
        if self.have == 0 {
            (self.window, self.good) = (0, 0);
        }
        if self.have == code.bits {
            let told = if c.dir > 0 { code.fwd(self.window) >> top } else { code.back(self.window) & 1 };
            self.good = if told == b { (self.good + 1).min(PROOF) } else { 0 };
        } else {
            self.have += 1;
        }
        self.window = if c.dir > 0 { (self.window >> 1) | (b << top) } else { ((self.window << 1) & code.mask()) | b };
        if self.good < PROOF {
            // (Once a place was found, the way up is known.)
            self.vain += self.offset.is_none() as u16;
            if self.vain > OTHER_WAY_UP {
                self.vain = 0;
                self.reader.flip();
                self.last = None;
            }
            return;
        }
        self.vain = 0;
        if self.offset.is_some() && self.bad < BAD {
            return;
        }
        // (Not found: a place the record does not have. No use looking again
        // at the next cycle.)
        self.good = 0;
        let Some(oldest) = self.finder.find(self.window) else { return };
        let here = if c.dir > 0 { oldest + top as i64 } else { oldest };
        let moved = self.offset.map(|o| (here - (c.n + o)).unsigned_abs() as f64);
        self.dropped |= moved.is_none_or(|m| m > DROP_SECS * self.tone);
        self.offset = Some(here - c.n);
        (self.state, self.at) = (self.window, oldest);
        self.bad = 0.0;
    }

    /// Where the needle is, in seconds from the track's start; None until
    /// the first place was read.
    pub fn place(&self) -> Option<f64> {
        Some((self.reader.at() + self.offset? as f64 - self.lead) / self.tone)
    }

    /// The bits fit the place.
    pub fn locked(&self) -> bool {
        self.offset.is_some() && self.bad < BAD
    }

    /// The needle was put down somewhere else since the last call (or found
    /// for the first time).
    pub fn take_drop(&mut self) -> bool {
        std::mem::take(&mut self.dropped)
    }
}

// ------------------------------------------------------ our own signal --

/// How long our record is, seconds.
pub const SIGNAL_SECS: u32 = 900;
const SIGNAL_RATE: u32 = 44100;
/// The circle's radius for a one and a zero.
const ONE: f64 = 0.5;
const ZERO: f64 = 0.35;

/// How far out the circle is at `at` (0 … 1) of a cycle: flat in its middle
/// half, going over into the cycles before and after round its ends.
fn radius(before: bool, now: bool, after: bool, at: f64) -> f64 {
    let of = |bit: bool| if bit { ONE } else { ZERO };
    let (from, to, x) = if at < 0.5 { (before, now, at + 0.25) } else { (now, after, at - 0.75) };
    let w = 0.5 - 0.5 * (PI * (x / 0.5).clamp(0.0, 1.0)).cos();
    of(from) * (1.0 - w) + of(to) * w
}

/// Our control signal as a WAV (44.1 kHz, 16 bit), for a CD or a pressed
/// record. An unfinished file is removed; cancelled: `Interrupted`.
pub fn write_signal(path: &Path, cancel: &AtomicBool) -> io::Result<()> {
    write_secs(path, SIGNAL_SECS, cancel)
}

fn write_secs(path: &Path, secs: u32, cancel: &AtomicBool) -> io::Result<()> {
    // (Where there is nothing to write to, nothing is removed either.)
    let mut out = encode::create(path, encode::Format::Wav, 16, SIGNAL_RATE)?;
    let mut write = || {
        let mut signal = Signal::new();
        let mut block = Vec::with_capacity(4096 * 2);
        let mut left = secs as usize * SIGNAL_RATE as usize;
        while left > 0 {
            if cancel.load(Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = left.min(4096);
            block.clear();
            block.extend(signal.by_ref().take(n).flatten());
            out.write(&block)?;
            left -= n;
        }
        Ok(())
    };
    let done = write().and_then(|()| out.finish());
    if done.is_err() {
        let _ = std::fs::remove_file(path);
    }
    done
}

/// Our signal, frame by frame.
struct Signal {
    /// Ten cycles are a whole number of frames: the angle repeats exactly.
    frame: usize,
    state: u32,
    before: bool,
}

impl Signal {
    const TURN: usize = SIGNAL_RATE as usize / 100;

    fn new() -> Signal {
        let o = Code::own();
        Signal { frame: 0, state: o.origin, before: o.back(o.origin) & 1 == 1 }
    }
}

impl Iterator for Signal {
    type Item = [f32; 2];

    fn next(&mut self) -> Option<[f32; 2]> {
        let at = (self.frame * 10 % Self::TURN) as f64 / Self::TURN as f64;
        let r = radius(self.before, self.state & 1 == 1, self.state & 2 == 2, at);
        let frame = [(r * (TAU * at).cos()) as f32, (r * (TAU * at).sin()) as f32];
        self.frame += 1;
        if self.frame * 10 / Self::TURN != (self.frame - 1) * 10 / Self::TURN {
            self.before = self.state & 1 == 1;
            self.state = Code::own().fwd(self.state);
        }
        self.frame %= Self::TURN;
        Some(frame)
    }
}

// ---------------------------------------------------- learning a record --

/// What a record turned out to be. Its cycle 0 is where the needle was put
/// down to learn it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Learned {
    /// The tone, Hz, as it played.
    pub tone: f64,
    /// The channels run the other way round.
    pub reverse: bool,
    pub code: Code,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LearnError {
    /// No tone, or not for long enough.
    Quiet,
    /// The speed wanders.
    Unsteady,
    /// No register foretells the bits (or there are none).
    NoCode,
}

/// The least of a record to learn from, seconds.
const LEARN_SECS: f64 = 4.0;
/// The turntable may take this long to get up to speed.
const RUN_UP_SECS: f64 = 5.0;
/// How far the speed may wander.
const STEADY: f64 = 0.02;
/// Bits a register is worked out from, and how far apart the tries are.
const TRY_BITS: usize = 128;
const TRY_STEP: usize = 37;
/// The first bits are not tried: the needle and the levels settle.
const TRY_FROM: usize = 150;
/// The part of the bits a register must foretell.
const FORETOLD: f64 = 0.9;
/// A code that repeats sooner than this says nothing about the place. (Hum
/// on a plain tone makes one, too: that of its own beat.)
const REPEAT_SECS: f64 = 300.0;

/// A signal that lasts this long is the record playing. (The needle coming
/// down on a standing one thumps, and half a second later that is gone.)
const STAYS_SECS: f64 = 0.8;

/// Waits for a record to start playing.
pub struct Onset {
    dec: Decoder,
    stays: usize,
    /// Frames fed so far, and the one the signal has been there since.
    fed: usize,
    since: Option<usize>,
}

impl Onset {
    pub fn new(sr: f64) -> Onset {
        Onset { dec: Decoder::new(sr, TONE_1K, false), stays: (STAYS_SECS * sr) as usize, fed: 0, since: None }
    }

    /// Feed what came; the frame, counted from the first one ever fed, where
    /// the record started, once that is sure.
    pub fn feed(&mut self, frames: &[[f32; 2]]) -> Option<usize> {
        for f in frames {
            self.dec.sample(f[0], f[1]);
            self.since = self.since.filter(|_| self.dec.present()).or(self.dec.present().then_some(self.fed));
            self.fed += 1;
            if let Some(from) = self.since.filter(|s| self.fed - s >= self.stays) {
                return Some(from);
            }
        }
        None
    }

    /// There is a signal, which may stay.
    pub fn hears(&self) -> bool {
        self.since.is_some()
    }
}

/// Find out by what law a record codes its places, from what it plays
/// from where the needle was put down, at a steady normal speed. Takes a
/// second or so: for a worker thread.
pub fn learn(frames: &[[f32; 2]], sr: f64) -> Result<Learned, LearnError> {
    let start = Onset::new(sr).feed(frames).ok_or(LearnError::Quiet)?;
    let frames = &frames[start..];
    if (frames.len() as f64) < LEARN_SECS * sr {
        return Err(LearnError::Quiet);
    }
    // The tone in each tenth of a second, Hz (below 0: turning the other
    // way), from how far the circle got.
    let mut dec = Decoder::new(sr, TONE_1K, false);
    let mut tones = Vec::new();
    let mut last: Option<f64> = None;
    for tenth in frames.chunks_exact((sr / 10.0) as usize) {
        let mut turned = 0.0;
        for f in tenth {
            let turn = dec.circle(f[0], f[1]).map(|c| c[2]);
            if let (Some(a), Some(b)) = (last, turn) {
                turned += b - a - (b - a).round();
            }
            last = turn;
        }
        if !dec.present() {
            return Err(LearnError::Quiet);
        }
        tones.push(turned * sr / tenth.len() as f64);
    }
    let usual = {
        let mut s = tones.clone();
        s.sort_by(f64::total_cmp);
        s[s.len() / 2]
    };
    if usual.abs() < 100.0 {
        return Err(LearnError::Unsteady);
    }
    // (Tenth 0 has the start of the sound in it.)
    let steady_from = tones.iter().rposition(|v| (v / usual - 1.0).abs() > STEADY).map_or(1, |i| i + 1);
    if steady_from as f64 / 10.0 > RUN_UP_SECS.min(frames.len() as f64 / sr / 2.0) {
        return Err(LearnError::Unsteady);
    }
    let steady = &tones[steady_from..];
    let tone = (steady.iter().sum::<f64>() / steady.len() as f64).abs();

    let reverse = usual < 0.0;
    let mut dec = Decoder::new(sr, tone, reverse);
    let mut readers: Vec<(Reader, Bits)> = (0..=4).map(|f| (Reader::new(f), Bits::default())).collect();
    for f in frames {
        let Some([l, r, turn]) = dec.circle(f[0], f[1]) else { continue };
        for (reader, bits) in &mut readers {
            if let Some(c) = reader.feed(l, r, turn) {
                bits.push(c);
            }
        }
    }
    let repeat = (REPEAT_SECS * tone) as u32;

    // The other way up a register has one bit more: the shortest is it.
    readers
        .iter()
        .filter(|(_, b)| b.balanced())
        .flat_map(|(r, b)| [false, true].map(|invert| b.law(r.feature, invert, repeat)))
        .flatten()
        .min_by(|a, b| a.0.bits.cmp(&b.0.bits).then(b.1.total_cmp(&a.1)))
        .map(|(code, _)| Learned { tone, reverse, code })
        .ok_or(LearnError::NoCode)
}

/// The bits of a take, by cycle from the first one heard.
#[derive(Default)]
struct Bits {
    first: Option<i64>,
    bits: Vec<Option<bool>>,
}

impl Bits {
    fn push(&mut self, c: Cycle) {
        let i = c.n - *self.first.get_or_insert(c.n);
        if let Ok(i) = usize::try_from(i) {
            if i >= self.bits.len() {
                self.bits.resize(i + 1, None);
            }
            self.bits[i] = c.bit;
        }
    }

    /// Ones and zeros about as often: else it is not where the code is.
    fn balanced(&self) -> bool {
        let known = self.bits.iter().flatten().count();
        let ones = self.bits.iter().flatten().filter(|b| **b).count();
        known * 2 > self.bits.len() && (0.3..=0.7).contains(&(ones as f64 / known.max(1) as f64))
    }

    /// The register that foretells these bits, and how many of them.
    fn law(&self, feature: u8, invert: bool, repeat: u32) -> Option<(Code, f64)> {
        let bits: Vec<Option<bool>> = self.bits.iter().map(|b| b.map(|b| b != invert)).collect();
        let from = TRY_FROM.min(bits.len());
        let mut tried = None;
        bits[from..].windows(TRY_BITS).step_by(TRY_STEP).find_map(|w| {
            let w: Option<Vec<bool>> = w.iter().copied().collect();
            let (len, taps) = register(&w?)?;
            // (A clean record gives the same wrong one over and over.)
            if !(12..=32).contains(&len) || tried.replace((len, taps)) == Some((len, taps)) {
                return None;
            }
            let mut code = Code { bits: len as u8, taps, origin: 1, feature, invert };
            let (told, origin) = foretold(&code, &bits)?;
            code.origin = origin;
            (told >= FORETOLD && code.valid() && code.longer_than(repeat)).then_some((code, told))
        })
    }
}

/// How much of `bits` the register foretells, and the register at the
/// first of them (from the first stretch without a miss).
fn foretold(code: &Code, bits: &[Option<bool>]) -> Option<(f64, u32)> {
    let top = code.bits - 1;
    let (mut s, mut have, mut good) = (0u32, 0u8, 0u8);
    let (mut told, mut asked) = (0usize, 0usize);
    let mut origin = None;
    for (i, b) in bits.iter().enumerate() {
        let Some(b) = b.map(|b| b as u32) else {
            have = 0;
            continue;
        };
        if have == code.bits {
            let right = code.fwd(s) >> top == b;
            asked += 1;
            told += right as usize;
            good = if right { (good + 1).min(PROOF) } else { 0 };
        } else {
            (have, good) = (have + 1, 0);
        }
        s = (s >> 1) | (b << top);
        if good == PROOF && origin.is_none() {
            origin = Some((0..=i - code.bits as usize).fold(s, |s, _| code.back(s)));
        }
    }
    Some((told as f64 / asked.max(1) as f64, origin?))
}

/// The shortest linear feedback register that makes `s` (Berlekamp and
/// Massey's method, over bits): its length and taps as in [`Code`]. None
/// if it would be longer than 32.
fn register(s: &[bool]) -> Option<(usize, u32)> {
    let (mut c, mut b) = (1u64, 1u64);
    let (mut len, mut shift) = (0usize, 1usize);
    for n in 0..s.len() {
        let miss = (0..=len).filter(|&i| c >> i & 1 == 1 && s[n - i]).count() % 2 == 1;
        if !miss {
            shift += 1;
        } else if 2 * len <= n {
            if n + 1 - len > 32 {
                return None;
            }
            (c, b) = (c ^ (b << shift), c);
            (len, shift) = (n + 1 - len, 1);
        } else {
            c ^= b << shift;
            shift += 1;
        }
    }
    // The bit i back is bit `len - i` of the register.
    let taps = (1..=len).filter(|&i| c >> i & 1 == 1).fold(0u32, |t, i| t | 1 << (len - i));
    Some((len, taps))
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// How the bits are put on the circle.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Way {
        /// As on our own record.
        Radius,
        /// The radius jumps with each cycle.
        Both,
        /// The right channel's peaks upwards are lower for a zero.
        RightPeak,
        /// The left channel's peaks downwards are.
        LeftDip,
        /// No bits at all.
        Tone,
    }

    /// `secs` of a 1 kHz record coded by `code`, from cycle `start`, at
    /// `speed(t)`. The bits are as the register has them (`code.invert`
    /// turns them over on the record).
    pub fn play(code: &Code, start: f64, secs: f64, sr: f64, way: Way, speed: impl Fn(f64) -> f64) -> Vec<[f32; 2]> {
        let mut at = start.floor() as i64;
        let mut s = (0..at).fold(code.origin, |s, _| code.fwd(s));
        let bit = |s: u32| (s & 1 == 1) != code.invert;
        let mut phase = start;
        (0..(secs * sr).round() as usize)
            .map(|i| {
                while at < phase.floor() as i64 {
                    s = code.fwd(s);
                    at += 1;
                }
                while at > phase.floor() as i64 {
                    s = code.back(s);
                    at -= 1;
                }
                let x = phase - phase.floor();
                let (now, low) = (bit(s), 0.75);
                let (mut l, mut r) = ((TAU * x).cos() * 0.5, (TAU * x).sin() * 0.5);
                match way {
                    Way::Radius => {
                        let k = radius(bit(code.back(s)), now, bit(code.fwd(s)), x) / 0.5;
                        (l, r) = (l * k, r * k);
                    }
                    Way::Both if !now => (l, r) = (l * low, r * low),
                    Way::RightPeak if !now && x < 0.5 => r *= low,
                    Way::LeftDip if !now && (0.25..0.75).contains(&x) => l *= low,
                    _ => {}
                }
                phase += 1000.0 * speed(i as f64 / sr) / sr;
                [l as f32, r as f32]
            })
            .collect()
    }

    /// White noise, about normal, the same every time.
    pub fn noise(mut seed: u32) -> impl FnMut() -> f32 {
        move || {
            let mut sum = 0.0;
            for _ in 0..12 {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                sum += (seed >> 9) as f32 / (1 << 23) as f32;
            }
            sum - 6.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::*;
    use super::*;

    const SR: f64 = 48000.0;

    /// A deck's decoder for our own record at rate `sr`.
    fn own(sr: f64, reverse: bool) -> Decoder {
        thread_local! {
            static FINDER: Arc<Finder> = Arc::new(Finder::new(Code::own(), 0, SIGNAL_SECS * 1000));
        }
        Decoder::new(sr, TONE_1K, reverse).with_code(Tracker::new(FINDER.with(Arc::clone), OWN_LEAD, TONE_1K))
    }

    fn feed(d: &mut Decoder, frames: &[[f32; 2]]) {
        frames.iter().for_each(|f| d.sample(f[0], f[1]));
    }

    /// The record's cycle the decoder is at.
    fn cycle(d: &mut Decoder) -> Option<f64> {
        d.code().unwrap().place().map(|p| p * TONE_1K + OWN_LEAD as f64)
    }

    /// Feeds until the place is found: after how many milliseconds.
    fn found_after(d: &mut Decoder, frames: &[[f32; 2]], sr: f64) -> f64 {
        for (i, f) in frames.iter().enumerate() {
            d.sample(f[0], f[1]);
            if d.code().unwrap().take_drop() {
                return i as f64 / sr * 1000.0;
            }
        }
        f64::INFINITY
    }

    #[test]
    fn our_register_names_every_cycle() {
        let c = Code::own();
        assert!(c.valid());
        let mut s = c.origin;
        let mut n = 0u32;
        loop {
            let next = c.fwd(s);
            assert_eq!(c.back(next), s);
            s = next;
            n += 1;
            if s == c.origin {
                break;
            }
        }
        assert_eq!(n, (1 << 20) - 1, "every state but the empty one");
        assert!(c.longer_than(n - 1) && !c.longer_than(n));

        let f = Finder::new(c, 5000, 900_000);
        let mut s = (0..5000).fold(c.origin, |s, _| c.back(s));
        for k in -5000..900_000i64 {
            if k % 997 == 0 || !(-4990..899_990).contains(&k) {
                assert_eq!(f.find(s), Some(k));
            }
            s = c.fwd(s);
        }
        let past = (0..5000).fold(s, |s, _| c.fwd(s));
        assert_eq!(f.find(past), None, "not on the record");
        assert_eq!(f.find(0), None);
        // One that comes round before the record ends is known once.
        let short = Code { bits: 12, taps: 0b1010011, origin: 1, feature: 0, invert: false };
        let f = Finder::new(short, 0, 1_000_000);
        assert!(f.known.len() < 100);
        assert_eq!(f.find((0..70).fold(1, |s, _| short.fwd(s))), Some(70));
    }

    #[test]
    fn the_place_is_found_at_once() {
        for start in [0.0, 1.5, 2000.25, 61_234.7, 899_000.0] {
            let mut d = own(SR, false);
            let sig = play(&Code::own(), start, 0.2, SR, Way::Radius, |_| 1.0);
            let ms = found_after(&mut d, &sig, SR);
            assert!(ms < 60.0, "from {start}: {ms} ms");
            feed(&mut d, &sig[(ms / 1000.0 * SR) as usize + 1..]);
            let at = cycle(&mut d).unwrap();
            assert!((at - start - 200.0).abs() < 1.0, "from {start}: {at}");
            assert!(d.code().unwrap().locked() && !d.code().unwrap().take_drop());
        }
    }

    #[test]
    fn at_any_speed_rate_and_with_noise() {
        // Speed, sample rate, noise against a tone of 0.5.
        for (speed, sr, hiss) in [
            (1.08, SR, 0.0),
            (0.3, SR, 0.0),
            (-1.0, SR, 0.0),
            (3.0, SR, 0.0),
            (1.0, 44100.0, 0.0),
            (1.0, 96000.0, 0.0),
            (1.0, SR, 0.05),
            (-1.0, 44100.0, 0.05),
            (1.0, 96000.0, 0.05),
        ] {
            for start in [30_000.0, 512_345.6] {
                let mut d = own(sr, false);
                let mut n = noise(7);
                let secs = 1.0;
                let mut sig = play(&Code::own(), start, secs, sr, Way::Radius, |_| speed);
                sig.iter_mut().flatten().for_each(|x| *x += n() * hiss);
                let ms = found_after(&mut d, &sig, sr);
                let what = format!("{speed}× at {sr} Hz, noise {hiss}, from {start}");
                assert!(ms < 60.0 / f64::abs(speed).min(1.0) * if hiss > 0.0 { 1.5 } else { 1.0 }, "{what}: {ms} ms");
                feed(&mut d, &sig[(ms / 1000.0 * sr) as usize + 1..]);
                let at = cycle(&mut d).unwrap();
                assert!((at - start - 1000.0 * speed * secs).abs() < 1.0, "{what}: {at}");
                assert!(d.code().unwrap().locked() && !d.code().unwrap().take_drop(), "{what}");
            }
        }
    }

    /// The channels wired the other way round, one of them quieter, hum of
    /// the mains and a constant on top.
    #[test]
    fn a_crooked_signal_still_tells_the_place() {
        let mut d = own(SR, true);
        let sig: Vec<[f32; 2]> = play(&Code::own(), 70_000.0, 1.0, SR, Way::Radius, |_| 1.0)
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let hum = 0.05 * (TAU * 50.0 * i as f64 / SR).sin() as f32;
                [f[0] * 0.6 + hum + 0.02, -f[1] + hum]
            })
            .collect();
        feed(&mut d, &sig);
        let at = cycle(&mut d).unwrap();
        assert!((at - 71_000.0).abs() < 1.0 && d.code().unwrap().locked(), "{at}");
        assert!((d.speed() - 1.0).abs() < 0.01);
    }

    /// However the two channels are wired and whichever way up they come: the
    /// place is found (`reverse` as calibrating would set it).
    #[test]
    fn any_wiring_tells_the_place() {
        let sig = play(&Code::own(), 50_000.0, 1.0, SR, Way::Radius, |_| 1.0);
        for wiring in 0..8 {
            let (swap, left, right) = (wiring & 1 == 1, wiring & 2 == 2, wiring & 4 == 4);
            let what = format!("swapped {swap}, upside down {left} {right}");
            let sig: Vec<[f32; 2]> = sig
                .iter()
                .map(|&[l, r]| if swap { [r, l] } else { [l, r] })
                .map(|[l, r]| [if left { -l } else { l }, if right { -r } else { r }])
                .collect();
            let mut d = own(SR, swap ^ left ^ right);
            let ms = found_after(&mut d, &sig, SR);
            assert!(ms < 300.0, "{what}: {ms} ms");
            feed(&mut d, &sig[(ms / 1000.0 * SR) as usize + 1..]);
            let at = cycle(&mut d).unwrap();
            assert!((at - 51_000.0).abs() < 0.5 && d.code().unwrap().locked(), "{what}: {at}");
            assert!((d.speed() - 1.0).abs() < 0.01 && !d.code().unwrap().take_drop(), "{what}");
            // Known from then on: the needle put down elsewhere is found at once.
            let elsewhere: Vec<[f32; 2]> = sig[..4800].to_vec();
            feed(&mut d, &vec![[0.0; 2]; 24000]);
            let ms = found_after(&mut d, &elsewhere, SR);
            assert!(ms < 80.0, "{what}, again: {ms} ms");
        }
    }

    #[test]
    fn a_scratch_is_followed_and_is_no_drop() {
        let speed = |t: f64| if (0.5..1.5).contains(&t) { 2.5 * (TAU * 3.0 * (t - 0.5)).sin() } else { 1.0 };
        let sig = play(&Code::own(), 100_000.0, 2.0, SR, Way::Radius, speed);
        let turned: f64 = (0..sig.len()).map(|i| 1000.0 * speed(i as f64 / SR) / SR).sum();
        let mut d = own(SR, false);
        let mut n = noise(3);
        let mut drops = 0;
        for f in &sig {
            d.sample(f[0] + n() * 0.01, f[1] + n() * 0.01);
            drops += d.code().unwrap().take_drop() as u32;
        }
        let at = cycle(&mut d).unwrap();
        assert!((at - 100_000.0 - turned).abs() < 1.0, "{at}");
        assert_eq!(drops, 1);
    }

    #[test]
    fn needle_up_and_down() {
        let mut d = own(SR, false);
        let code = Code::own();
        feed(&mut d, &play(&code, 50_000.0, 0.5, SR, Way::Radius, |_| 1.0));
        assert!(d.code().unwrap().take_drop());
        // Put down elsewhere with no silence between: seen soon.
        let ms = found_after(&mut d, &play(&code, 400_000.3, 0.5, SR, Way::Radius, |_| 1.0), SR);
        assert!(ms < 80.0, "{ms} ms");
        // Up for a while: the place stays, but is not trusted.
        feed(&mut d, &vec![[0.0; 2]; 24000]);
        let at = cycle(&mut d).unwrap();
        assert!(!d.code().unwrap().locked() && (at - 400_100.0).abs() < 500.0, "{at}");
        // Down again a little further: no drop, but the right place.
        let from = at + 100.0;
        feed(&mut d, &play(&code, from, 0.5, SR, Way::Radius, |_| 1.0));
        let at = cycle(&mut d).unwrap();
        assert!((at - from - 500.0).abs() < 1.0 && d.code().unwrap().locked(), "{at}");
        assert!(!d.code().unwrap().take_drop());
        // Further back: one.
        feed(&mut d, &vec![[0.0; 2]; 24000]);
        feed(&mut d, &play(&code, 9000.0, 0.5, SR, Way::Radius, |_| 1.0));
        assert!(d.code().unwrap().take_drop() && !d.code().unwrap().take_drop());
        assert!((cycle(&mut d).unwrap() - 9500.0).abs() < 1.0);
    }

    #[test]
    fn other_records_have_no_place() {
        let foreign = Code { bits: 22, taps: 0b11, origin: 12345, feature: 0, invert: false };
        for way in [Way::Tone, Way::Radius] {
            let mut d = own(SR, false);
            let mut n = noise(5);
            let mut sig = play(&foreign, 3000.0, 3.0, SR, way, |_| 1.0);
            sig.iter_mut().flatten().for_each(|x| *x += n() * 0.02);
            feed(&mut d, &sig);
            assert!(cycle(&mut d).is_none() && !d.code().unwrap().locked(), "{way:?}");
            assert!((d.speed() - 1.0).abs() < 0.05, "{way:?}: but its speed counts: {}", d.speed());
        }
    }

    #[test]
    fn a_foreign_record_is_learned() {
        for (bits, taps, origin, way, invert) in [
            (20, 0b1001, 77_777, Way::RightPeak, false),
            (23, 0b100001, 99_999, Way::LeftDip, true),
            (22, 0b11, 12_345, Way::Both, false),
            (20, 0b1001, 5, Way::Radius, true),
        ] {
            let code = Code { bits, taps, origin, feature: 0, invert };
            let what = format!("{bits} bits, {way:?}, inverted {invert}");
            // The needle down on a standing record, some way in; it gets up
            // to speed in a second. One bit in a hundred is wrong.
            let from = 6000.0;
            let spin = |t: f64| (t / 0.8).min(1.0) * 1.003;
            let mut n = noise(11);
            let mut sig = vec![[0.0; 2]; 5000];
            let (good, wrong) = (play(&code, from, 8.0, SR, way, spin), play(&Code { invert: !invert, ..code }, from, 8.0, SR, way, spin));
            let (mut phase, mut c, mut flip, mut dice) = (0.0, 0, false, noise(23));
            for (i, (g, w)) in good.iter().zip(&wrong).enumerate() {
                if phase as u32 != c {
                    c = phase as u32;
                    flip = dice() > 2.33;
                }
                phase += 1000.0 * spin(i as f64 / SR) / SR;
                let f = if flip { w } else { g };
                sig.push([f[0] + n() * 0.01, f[1] + n() * 0.01]);
            }
            let got = learn(&sig, SR).unwrap_or_else(|e| panic!("{what}: {e:?}"));
            assert_eq!((got.code.bits, got.code.taps, got.reverse), (bits, taps, false), "{what}");
            assert!((got.tone - 1003.0).abs() < 0.5, "{what}: {}", got.tone);
            // The needle down elsewhere: so far from where it was learned.
            let finder = Arc::new(Finder::new(got.code, 5000, 100_000));
            for (cycle, speed) in [(80_000.0, 1.0), (4000.0, 1.0), (30_000.0, -1.0)] {
                let mut d = Decoder::new(SR, 1000.0, false).with_code(Tracker::new(finder.clone(), 0, 1000.0));
                feed(&mut d, &play(&code, cycle, 0.5, SR, way, |_| speed));
                let place = d.code().unwrap().place().unwrap_or(f64::NAN) * 1000.0;
                assert!((place - (cycle + 500.0 * speed - from)).abs() < 3.0, "{what} from {cycle}: {place}");
            }
        }
    }

    /// The needle comes down on a standing record: a thump, and the platter
    /// starts a moment later.
    #[test]
    fn a_thump_before_the_record_starts() {
        for gap in [0.1, 0.3, 0.5, 1.0, 2.0] {
            let mut n = noise(17);
            let mut sig: Vec<[f32; 2]> = (0..((0.01 + gap) * SR) as usize)
                .map(|i| {
                    let thump = 0.9 * (-(i as f64) / (0.003 * SR)).exp() as f32;
                    [thump + n() * 0.0005, thump + n() * 0.0005]
                })
                .collect();
            let starts = sig.len();
            sig.extend(play(&Code::own(), 3000.0, 8.0, SR, Way::Radius, |t| (t / 0.8).min(1.0)));
            let got = learn(&sig, SR).unwrap_or_else(|e| panic!("{gap} s later: {e:?}"));
            assert_eq!((got.code.bits, got.code.taps, got.reverse), (20, 0b1001, false), "{gap}");
            // In pieces, as it comes in: the same start, told once it is sure.
            let mut onset = Onset::new(SR);
            let (n, from) = sig.chunks(480).enumerate().find_map(|(i, c)| Some((i, onset.feed(c)?))).unwrap();
            assert!(from <= starts + 480 && (gap < 0.5 || from >= starts), "{gap}: {from} for {starts}");
            assert!((n * 480).abs_diff(from) as f64 <= STAYS_SECS * SR + 480.0 && onset.hears());
        }
        // Nothing but thumps: no record.
        let thumps: Vec<[f32; 2]> = (0..6 * SR as usize).map(|i| [0.5 * (-((i % 48_000) as f64) / (0.003 * SR)).exp() as f32; 2]).collect();
        assert_eq!(learn(&thumps, SR), Err(LearnError::Quiet));
        // Neither is a constant from the input.
        assert_eq!(Onset::new(SR).feed(&vec![[0.05; 2]; 3 * SR as usize]), None);
    }

    #[test]
    fn a_record_the_other_way_round_is_learned() {
        let sig: Vec<_> = play(&Code::own(), 3000.0, 5.0, SR, Way::Radius, |_| 1.0).iter().map(|f| [f[0], -f[1]]).collect();
        let got = learn(&sig, SR).unwrap();
        assert!(got.reverse && got.code.taps == 0b1001 && got.code.bits == 20, "{got:?}");
    }

    #[test]
    fn what_cannot_be_learned() {
        let own = Code::own();
        let wobbly = play(&own, 0.0, 6.0, SR, Way::Radius, |t| 1.0 + 0.05 * (TAU * 0.5 * t).sin());
        assert_eq!(learn(&wobbly, SR), Err(LearnError::Unsteady));
        assert_eq!(learn(&vec![[0.0; 2]; 400_000], SR), Err(LearnError::Quiet));
        assert_eq!(learn(&[], SR), Err(LearnError::Quiet));
        let mut lifted = play(&own, 0.0, 3.0, SR, Way::Radius, |_| 1.0);
        lifted.resize(300_000, [0.0; 2]);
        assert_eq!(learn(&lifted, SR), Err(LearnError::Quiet));
        // A plain tone: clean, with noise, with hum (whose beat with the
        // tone looks like a register that comes round at once).
        for (sr, hiss, hum) in [(SR, 0.0, 0.0), (44100.0, 0.0, 0.0), (96000.0, 0.02, 0.0), (SR, 0.0, 0.05), (44100.0, 0.002, 0.05)] {
            let mut n = noise(1);
            let mut sig = play(&own, 0.0, 6.0, sr, Way::Tone, |_| 1.0);
            for (i, f) in sig.iter_mut().enumerate() {
                let h = hum * (TAU * 50.0 * i as f64 / sr).sin() as f32;
                *f = [f[0] + n() * hiss + h, f[1] + n() * hiss + h];
            }
            assert_eq!(learn(&sig, sr), Err(LearnError::NoCode), "{sr} Hz, noise {hiss}, hum {hum}");
        }
        // A code that repeats every four seconds tells no place.
        let short = Code { bits: 12, taps: 0b1010011, origin: 1, feature: 0, invert: false };
        assert_eq!(learn(&play(&short, 0.0, 6.0, SR, Way::Radius, |_| 1.0), SR), Err(LearnError::NoCode));
    }

    #[test]
    fn the_signal_file_reads_back() {
        let dir = std::env::temp_dir().join(format!("djmode-signal-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("signal.wav");
        let go = AtomicBool::new(false);
        write_secs(&path, 3, &go).unwrap();
        let b = std::fs::read(&path).unwrap();
        assert_eq!((&b[..4], &b[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        let track = crate::decode::decode_file(&path).unwrap();
        assert_eq!((track.sample_rate, track.frames()), (44100, 3 * 44100));
        assert!((b.len() as i64 - 3 * 44100 * 4).abs() < 200, "{}", b.len());
        // It is the signal the tests play, and reads as one.
        let file: Vec<[f32; 2]> = (0..track.frames()).map(|i| track.frame(i as isize)).map(|(l, r)| [l, r]).collect();
        let want = play(&Code::own(), 0.0, 3.0, 44100.0, Way::Radius, |_| 1.0);
        assert!(file.iter().flatten().zip(want.iter().flatten()).all(|(a, b)| (a - b).abs() < 2e-4));
        let mut d = own(44100.0, false);
        feed(&mut d, &file);
        let p = d.code().unwrap().place().unwrap();
        assert!((p - 1.0).abs() < 0.001, "3 s in, the track has played 1: {p}");

        // Cancelled: no file is left.
        let stop = AtomicBool::new(true);
        assert_eq!(write_secs(&path, 3, &stop).unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert!(!path.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
