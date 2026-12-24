//! Which part of a HID device's reports a control is, found by watching what
//! changes while the DJ moves it. Pure: reports in, a place out.
//!
//! First the device is left alone for a moment: what changes by itself (a
//! counter, a noisy sensor) is not the control. Then, of everything that
//! changed, a fader wins over an encoder and an encoder over a button (a
//! touch sensor fires along with its fader); two alike are one too many.

use std::collections::{BTreeSet, HashMap};

use serde::Serialize;

use super::hid::HidMode;

/// Data of a report, by the report's number.
pub type Report = (u8, Vec<u8>);

/// Where a control is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Found {
    pub report: u8,
    /// First bit, from the first data byte.
    pub at: u16,
    /// Bits, 1…16.
    pub len: u8,
    pub mode: HidMode,
    pub min: u16,
    pub max: u16,
}

const UNCLEAR: &str = "Не разобрать: двигайте только один орган";
const NOTHING: &str = "Ничего не изменилось: нажмите кнопку или проведите ручку от края до края";

/// Values that make a sweep, not a few states of something.
const MANY: usize = 8;
/// An encoder's step between two reports.
const STEP: i32 = 8;

/// The signed way from `a` to `b` round a field of `len` bits.
pub fn around(a: u32, b: u32, len: u8) -> i32 {
    let size = 1i32 << len;
    let d = (b as i32 - a as i32).rem_euclid(size);
    if d >= size / 2 {
        d - size
    } else {
        d
    }
}

fn distinct(v: &[u32]) -> usize {
    let mut v = v.to_vec();
    v.sort_unstable();
    v.dedup();
    v.len()
}

/// How far a series goes in all, against how far apart its ends are: 1 is a
/// clean sweep, the low half of a wide fader is far above.
fn wander(v: &[u32]) -> f64 {
    let (lo, hi) = (v.iter().min().copied().unwrap_or(0), v.iter().max().copied().unwrap_or(0));
    let all: f64 = v.windows(2).map(|w| w[1].abs_diff(w[0]) as f64).sum();
    all / (hi - lo).max(1) as f64
}

/// It counts round and round: small steps, and past the end at least once.
fn counts(v: &[u32], len: u8) -> bool {
    let half = 1i32 << (len - 1);
    let steps: Vec<(i32, i32)> = v.windows(2).filter(|w| w[0] != w[1]).map(|w| (around(w[0], w[1], len), w[1] as i32 - w[0] as i32)).collect();
    let most = STEP.min(half - 1);
    steps.len() >= 6 && steps.iter().all(|(s, _)| s.abs() <= most) && steps.iter().any(|(_, raw)| raw.abs() > half)
}

/// Bits that belong to nobody: they change with nothing touched.
#[derive(Default)]
struct Noise {
    /// Not to be looked at, by byte.
    mask: Vec<u8>,
    /// The lowest and highest value of each byte at rest.
    rest: Vec<(u8, u8)>,
    /// Bytes that only shake (a sensor): a real sweep there counts.
    shaky: Vec<bool>,
}

fn bit(data: &[u8], b: usize) -> bool {
    data[b / 8] >> (b % 8) & 1 == 1
}

fn noise(idle: &[&[u8]], moved: &[&[u8]], size: usize) -> Noise {
    let mut n = Noise { mask: vec![0; size], rest: vec![(255, 0); size], shaky: vec![false; size] };
    for f in idle {
        for (j, b) in f.iter().enumerate() {
            n.rest[j] = (n.rest[j].0.min(*b), n.rest[j].1.max(*b));
        }
    }
    for w in idle.windows(2) {
        for j in 0..size {
            n.mask[j] |= w[0][j] ^ w[1][j];
        }
    }
    // A run of such bits that only ever counts one way is a counter: the
    // bits above it join when it runs over, some of them not yet seen to.
    let mut b = 0;
    while b < size * 8 {
        if n.mask[b / 8] >> (b % 8) & 1 == 0 {
            b += 1;
            continue;
        }
        let from = b;
        while b < size * 8 && n.mask[b / 8] >> (b % 8) & 1 == 1 {
            b += 1;
        }
        let len = (b - from).min(16) as u8;
        let field = |f: &&[u8]| super::hid::extract(f, from as u16, len).unwrap_or(0);
        let steps: Vec<i32> = idle.iter().map(field).collect::<Vec<_>>().windows(2).map(|w| around(w[0], w[1], len)).filter(|s| *s != 0).collect();
        // (The way round of half a turn says nothing.)
        let one_way = steps.len() >= 3 && (steps.iter().all(|s| *s > 0) || steps.iter().all(|s| *s < 0));
        if one_way || len == 1 {
            let frames: Vec<&&[u8]> = idle.iter().chain(moved).collect();
            while b < size * 8 {
                // Bit `b` turns only when the bit below it goes from 1 to 0
                // (counting up) or from 0 to 1 (down).
                let turns: Vec<bool> = frames.windows(2).filter(|w| bit(w[0], b) != bit(w[1], b)).map(|w| bit(w[0], b - 1) != bit(w[1], b - 1)).collect();
                if turns.is_empty() || !turns.iter().all(|t| *t) {
                    break;
                }
                n.mask[b / 8] |= 1 << (b % 8);
                b += 1;
            }
        } else {
            n.shaky[from / 8..=(b - 1) / 8].fill(true);
        }
    }
    n
}

/// 2^k − 1 that holds `max`.
fn full(max: u32) -> u32 {
    (max + 1).next_power_of_two() - 1
}

/// A sweep as a fader: its field and ends, if it went far enough.
fn sweep(report: u8, at: usize, len: u8, v: &[u32]) -> Option<Found> {
    let (lo, hi) = (*v.iter().min()?, *v.iter().max()?);
    let top = full(hi);
    if distinct(v) < MANY || ((hi - lo) as f64) < 0.25 * top as f64 {
        return None;
    }
    let min = if (lo as f64) < 0.05 * top as f64 { 0 } else { lo };
    Some(Found { report, at: at as u16, len, mode: HidMode::Fader, min: min as u16, max: top as u16 })
}

/// What changed in the reports of one number.
fn candidates(report: u8, idle: &[&[u8]], moved: &[&[u8]]) -> (Vec<Found>, Vec<Found>, Vec<Found>) {
    let (mut faders, mut wheels, mut buttons) = (Vec::new(), Vec::new(), Vec::new());
    // Where it stood, then everything since; a report that comes in several
    // lengths is read as far as they all go.
    let frames: Vec<&[u8]> = idle.last().into_iter().chain(moved).copied().collect();
    let size = frames.iter().chain(idle).map(|f| f.len()).min().unwrap_or(0);
    if frames.len() < 2 || size == 0 {
        return (faders, wheels, buttons);
    }
    let n = noise(&idle.iter().map(|f| &f[..size]).collect::<Vec<_>>(), &moved.iter().map(|f| &f[..size]).collect::<Vec<_>>(), size);
    let raw: Vec<Vec<u32>> = (0..size).map(|j| frames.iter().map(|f| f[j] as u32).collect()).collect();
    // Shaking is not moving, but a sweep that goes far beyond it is.
    let mask: Vec<u8> = (0..size)
        .map(|j| {
            let (lo, hi) = (raw[j].iter().min().copied().unwrap_or(0), raw[j].iter().max().copied().unwrap_or(0));
            let rest = (n.rest[j].1 as u32).saturating_sub(n.rest[j].0 as u32);
            if n.shaky[j] && hi - lo >= rest + 64 {
                0
            } else {
                n.mask[j]
            }
        })
        .collect();
    let seen: Vec<Vec<u32>> = (0..size).map(|j| raw[j].iter().map(|v| v & !mask[j] as u32).collect()).collect();
    let bits: Vec<u8> = seen.iter().map(|v| v.windows(2).fold(0, |b, w| b | (w[0] ^ w[1]) as u8)).collect();
    let mut used = vec![false; size];

    // Faders of 9…16 bits: the low byte runs round and round, but both
    // together go smoothly.
    let mut j = 0;
    while j + 1 < size {
        let (lo, hi) = (j, j + 1);
        j += 1;
        if used[lo] || bits[lo] == 0 || bits[hi] & 1 == 0 || distinct(&seen[lo]) < MANY {
            continue;
        }
        // The high byte may hold something else above the value.
        let run = bits[hi].trailing_ones() as u8;
        let alone = seen[hi].iter().all(|v| v >> run == 0);
        let len = if alone { 16 } else { 8 + run };
        let v: Vec<u32> = seen[lo].iter().zip(&seen[hi]).map(|(l, h)| (l | h << 8) & ((1 << len) - 1)).collect();
        if wander(&v) > 0.8 * wander(&seen[lo]) {
            continue;
        }
        let top = full(v.iter().max().copied().unwrap_or(0)) as f64;
        let ends = v.iter().any(|x| (*x as f64) < 0.05 * top) && v.iter().any(|x| *x as f64 > 0.9 * top);
        // A wheel's wide counter is as smooth, but seldom goes from end to
        // end: its low byte says all there is to know.
        if !ends && counts(&seen[lo], 8) {
            wheels.push(Found { report, at: (lo * 8) as u16, len: 8, mode: HidMode::Counter, min: 0, max: 255 });
        } else if let Some(f) = sweep(report, lo * 8, len, &v) {
            faders.push(f);
        } else {
            continue;
        }
        (used[lo], used[hi]) = (true, true);
    }

    for j in (0..size).filter(|j| bits[*j] != 0) {
        if used[j] {
            continue;
        }
        let v = &seen[j];
        // The field inside the byte: from the first bit that changed to the last.
        let from = bits[j].trailing_zeros() as usize;
        let len = 8 - bits[j].leading_zeros() as usize - from;
        let field: Vec<u32> = v.iter().map(|x| x >> from & ((1 << len) - 1)).collect();
        let at = j * 8 + from;
        let one = |mode, at: usize, len: usize| Found { report, at: at as u16, len: len as u8, mode, min: 0, max: ((1u32 << len) - 1) as u16 };
        // (Backward steps, 0 and 255 in turns, look like a counter at its
        // end; but steps keep coming back to 0.)
        if len >= 3 && !returns_to_zero(v) && counts(&field, len as u8) {
            wheels.push(one(HidMode::Counter, at, len));
        } else if steps_from_zero(v) {
            // In 16 bits the upper byte only repeats the sign.
            let sign = |(l, h): (&u32, &u32)| *h == if *l > 127 { 255 } else { 0 };
            let wide = j + 1 < size && !used[j + 1] && bits[j + 1] == 255 && v.iter().zip(&seen[j + 1]).all(sign);
            used[j + 1..size.min(j + 2)].iter_mut().for_each(|u| *u |= wide);
            wheels.push(one(HidMode::Delta, j * 8, if wide { 16 } else { 8 }));
        } else if let Some(f) = sweep(report, j * 8, 8, v) {
            faders.push(f);
        } else {
            buttons.extend((0..8).filter(|b| bits[j] >> b & 1 == 1).map(|b| one(HidMode::Button, j * 8 + b, 1)));
        }
    }
    (faders, wheels, buttons)
}

/// Of the changes a good part are back to 0.
fn returns_to_zero(v: &[u32]) -> bool {
    let changes = v.windows(2).filter(|w| w[0] != w[1]).count();
    v.windows(2).filter(|w| w[0] != 0 && w[1] == 0).count() * 4 >= changes
}

/// Zero most of the time, small steps forward and back otherwise.
fn steps_from_zero(v: &[u32]) -> bool {
    let signed: Vec<i32> = v.iter().map(|x| *x as u8 as i8 as i32).collect();
    let starts = signed.windows(2).filter(|w| w[0] == 0 && w[1] != 0).count();
    let back = signed.iter().any(|s| *s < 0);
    let more = distinct(v) > 2;
    signed.contains(&0) && signed.iter().all(|s| s.abs() <= 48) && (back || more) && starts >= if back { 1 } else { 3 }
}

/// Data of the reports with number `n`.
fn numbered(list: &[Report], n: u8) -> Vec<&[u8]> {
    list.iter().filter(|r| r.0 == n).map(|r| r.1.as_slice()).collect()
}

/// The control that was moved, from the reports with nothing touched and
/// those that came after.
pub fn classify(idle: &[Report], moved: &[Report]) -> Result<Found, String> {
    let numbers: BTreeSet<u8> = idle.iter().chain(moved).map(|(n, _)| *n).collect();
    let (mut faders, mut wheels, mut buttons) = (Vec::new(), Vec::new(), Vec::new());
    for n in numbers {
        let (f, w, b) = candidates(n, &numbered(idle, n), &numbered(moved, n));
        faders.extend(f);
        wheels.extend(w);
        buttons.extend(b);
    }
    match [faders, wheels, buttons].into_iter().find(|l| !l.is_empty()) {
        None => Err(NOTHING.into()),
        Some(l) if l.len() == 1 => Ok(l[0]),
        Some(_) => Err(UNCLEAR.into()),
    }
}

/// With nothing touched, s.
const QUIET: f64 = 0.7;
/// Still for this long: the move is over.
const STILL: f64 = 0.6;
/// A move takes no longer than this…
const MOVE: f64 = 6.0;
/// …and begins no later.
const WAIT: f64 = 20.0;
/// Reports kept (a device may send a thousand a second).
const KEEP: usize = 20_000;

/// What the window is told while learning.
#[derive(Clone, Debug, PartialEq)]
pub enum Phase {
    Quiet,
    Move,
    Done(Found),
    Failed(String),
}

/// Learning one control, report by report.
pub struct Learner {
    pub device: String,
    started: Option<f64>,
    moving: bool,
    /// The first and the last change.
    changed: Option<(f64, f64)>,
    last: HashMap<u8, Vec<u8>>,
    noisy: HashMap<u8, Vec<u8>>,
    idle: Vec<Report>,
    moved: Vec<Report>,
}

impl Learner {
    pub fn new(device: String) -> Learner {
        Learner { device, started: None, moving: false, changed: None, last: HashMap::new(), noisy: HashMap::new(), idle: Vec::new(), moved: Vec::new() }
    }

    /// Begin: `last` is what the device sent before, since one that only
    /// reports changes says nothing now.
    pub fn begin(&mut self, now: f64, last: &HashMap<u8, Vec<u8>>) -> Option<Phase> {
        if self.started.is_some() {
            return None;
        }
        self.started = Some(now);
        self.last.clone_from(last);
        self.idle.extend(last.iter().map(|(n, d)| (*n, d.clone())));
        Some(Phase::Quiet)
    }

    pub fn feed(&mut self, now: f64, report: u8, data: &[u8]) {
        let before = self.last.insert(report, data.to_vec());
        if before.as_deref() == Some(data) {
            return;
        }
        let noisy = self.noisy.entry(report).or_default();
        noisy.resize(data.len().max(noisy.len()), 0);
        let change = |j: usize, b: u8| before.as_ref().and_then(|p| p.get(j)).map_or(0, |p| p ^ b);
        if self.moving {
            // (Reports that differ in what never rests do not hold it up.)
            if before.is_none() || data.iter().enumerate().any(|(j, b)| change(j, *b) & !noisy[j] != 0) {
                self.changed = Some((self.changed.map_or(now, |(first, _)| first), now));
            }
            if self.moved.len() < KEEP {
                self.moved.push((report, data.to_vec()));
            }
        } else {
            for (j, b) in data.iter().enumerate() {
                noisy[j] |= change(j, *b);
            }
            if self.idle.len() < KEEP {
                self.idle.push((report, data.to_vec()));
            }
        }
    }

    /// What comes next, if it is time.
    pub fn tick(&mut self, now: f64) -> Option<Phase> {
        let started = self.started?;
        if !self.moving {
            return (now - started >= QUIET).then(|| {
                self.moving = true;
                self.started = Some(now);
                Phase::Move
            });
        }
        let over = match self.changed {
            Some((first, last)) => now - last >= STILL || now - first >= MOVE,
            None => now - started >= WAIT,
        };
        over.then(|| match classify(&self.idle, &self.moved) {
            Ok(f) => Phase::Done(f),
            Err(e) => Phase::Failed(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reports of 8 bytes, byte 0 a clock when `clock`, changed by `f` for
    /// each step.
    fn series(n: usize, f: impl Fn(usize, &mut [u8])) -> Vec<Report> {
        (0..n)
            .map(|i| {
                let mut d = vec![0u8, 0x10, 0, 128, 0, 0, 0, 0];
                f(i, &mut d);
                (0, d)
            })
            .collect()
    }

    fn still() -> Vec<Report> {
        series(3, |_, _| {})
    }

    fn found(at: u16, len: u8, mode: HidMode, min: u16, max: u16) -> Result<Found, String> {
        Ok(Found { report: 0, at, len, mode, min, max })
    }

    #[test]
    fn a_button() {
        let press = series(4, |i, d| d[2] = if (1..3).contains(&i) { 0x20 } else { 0 });
        assert_eq!(classify(&still(), &press), found(21, 1, HidMode::Button, 0, 1));
        // From a device that reports changes only, held down and still held.
        assert_eq!(classify(&still()[..1], &press[1..2]), found(21, 1, HidMode::Button, 0, 1));
        // One that is down at rest.
        let up = series(2, |i, d| d[1] = if i == 0 { 0 } else { 0x10 });
        assert_eq!(classify(&still(), &up), found(12, 1, HidMode::Button, 0, 1));
        assert_eq!(classify(&still(), &still()), Err(NOTHING.into()));
        assert_eq!(classify(&[], &[]), Err(NOTHING.into()));
    }

    #[test]
    fn faders() {
        // 8 bits, of which the hand did not quite reach the ends.
        let eight = series(60, |i, d| d[3] = (2 + i * 251 / 59) as u8);
        assert_eq!(classify(&series(3, |_, d| d[3] = 2), &eight), found(24, 8, HidMode::Fader, 0, 255));
        // 7 bits in a byte.
        let seven = series(40, |i, d| d[4] = (i * 127 / 39) as u8);
        assert_eq!(classify(&still(), &seven), found(32, 8, HidMode::Fader, 0, 127));
        // Starting from the middle, there and back: slow, so in small steps.
        let slow = series(300, |i, d| d[3] = if i < 128 { 128 + i } else { 255 - (i - 128) } as u8);
        assert_eq!(classify(&still(), &slow), found(24, 8, HidMode::Fader, 84, 255));
        // 12 bits in 16, fast and slow.
        for n in [30, 700, 2000] {
            let wide = series(n, |i, d| d[5..7].copy_from_slice(&((i * 4095 / (n - 1)) as u16).to_le_bytes()));
            assert_eq!(classify(&still(), &wide), found(40, 16, HidMode::Fader, 0, 4095), "{n} reports");
        }
        // All 16 bits, and 10 bits below two that belong to something else.
        let sixteen = series(200, |i, d| d[5..7].copy_from_slice(&((i * 65535 / 199) as u16).to_le_bytes()));
        assert_eq!(classify(&still(), &sixteen), found(40, 16, HidMode::Fader, 0, 65535));
        let ten = series(200, |i, d| d[5..7].copy_from_slice(&((i * 1023 / 199) as u16 | 0x4000).to_le_bytes()));
        assert_eq!(classify(&series(3, |_, d| d[6] = 0x40), &ten), found(40, 10, HidMode::Fader, 0, 1023));
    }

    #[test]
    fn a_fader_with_a_touch_sensor() {
        let touched = |n: usize| series(n, move |i, d| {
            d[2] = if i > 0 && i < n - 1 { 0x04 } else { 0 };
            d[3] = (i * 255 / (n - 1)) as u8;
        });
        assert_eq!(classify(&series(3, |_, d| d[3] = 0), &touched(80)), found(24, 8, HidMode::Fader, 0, 255), "the byte below is not its low half");
        // The touch in the byte of the wide value's top.
        let wide = series(200, |i, d| d[5..7].copy_from_slice(&((i * 1023 / 199) as u16 | if i > 0 && i < 199 { 0x8000 } else { 0 }).to_le_bytes()));
        assert_eq!(classify(&still(), &wide), found(40, 10, HidMode::Fader, 0, 1023));
    }

    #[test]
    fn encoders() {
        // A counter that wraps, forward and back.
        let up = series(40, |i, d| d[4] = (230 + i + i / 2) as u8);
        assert_eq!(classify(&series(3, |_, d| d[4] = 230), &up), found(32, 8, HidMode::Counter, 0, 255));
        let down = series(40, |i, d| d[4] = 20u8.wrapping_sub(i as u8));
        assert_eq!(classify(&series(3, |_, d| d[4] = 20), &down), found(32, 8, HidMode::Counter, 0, 255));
        // Of half a byte, in the upper one.
        let nibble = series(30, |i, d| d[4] = ((i % 16) << 4) as u8);
        assert_eq!(classify(&still(), &nibble), found(36, 4, HidMode::Counter, 0, 15));
        // A wheel that counts in 16 bits.
        let wheel = series(300, |i, d| d[5..7].copy_from_slice(&(20_000 + i as u16 * 3).to_le_bytes()));
        assert_eq!(classify(&series(3, |_, d| d[5..7].copy_from_slice(&20_000u16.to_le_bytes())), &wheel), found(40, 8, HidMode::Counter, 0, 255));
        // Steps in each report, back and forward.
        for steps in [[1u8, 2, 1, 3, 1], [255, 254, 255, 255, 253]] {
            let delta = series(20, |i, d| d[4] = if i % 2 == 1 { steps[i / 2 % 5] } else { 0 });
            assert_eq!(classify(&still(), &delta), found(32, 8, HidMode::Delta, 0, 255), "{steps:?}");
        }
        // The same in 16 bits, both ways.
        let wide = series(20, |i, d| d[4..6].copy_from_slice(&(if i % 2 == 1 { [-1i16, 2, -3][i / 2 % 3] } else { 0 }).to_le_bytes()));
        assert_eq!(classify(&still(), &wide), found(32, 16, HidMode::Delta, 0, 65535));
        // A counter that stood at 0, turned back.
        let from_zero = series(40, |i, d| d[4] = 0u8.wrapping_sub(i as u8));
        assert_eq!(classify(&still(), &from_zero), found(32, 8, HidMode::Counter, 0, 255));
    }

    #[test]
    fn what_never_rests_is_ignored() {
        // A clock in byte 0 that will pass on to byte 1 only later, and a
        // shaking sensor in byte 7.
        let busy = |i: usize, d: &mut [u8]| {
            d[0..2].copy_from_slice(&(0x1000 + i as u16 * 3).to_le_bytes());
            d[7] = 100 + (i % 3) as u8;
        };
        let idle = series(80, busy);
        let press = series(400, |i, d| {
            busy(i + 80, d);
            d[2] = if (50..90).contains(&i) { 2 } else { 0 };
        });
        assert_eq!(classify(&idle, &press), found(17, 1, HidMode::Button, 0, 1));
        assert_eq!(classify(&idle, &series(400, |i, d| busy(i + 80, d))), Err(NOTHING.into()));
        // A counter in the upper bits of a byte, buttons below it.
        let packed = |i: usize, d: &mut [u8]| d[6] = ((i % 64) << 2) as u8;
        let press = series(100, |i, d| {
            packed(i + 70, d);
            d[6] |= if (20..40).contains(&i) { 1 } else { 0 };
        });
        assert_eq!(classify(&series(70, packed), &press), found(48, 1, HidMode::Button, 0, 1));
        // The shaking one itself, swept.
        let sweep = series(200, |i, d| {
            busy(i + 80, d);
            d[7] = (i * 255 / 199) as u8;
        });
        assert_eq!(classify(&idle, &sweep), found(56, 8, HidMode::Fader, 0, 255));
    }

    #[test]
    fn two_controls_are_one_too_many() {
        let two = series(50, |i, d| {
            d[3] = (i * 255 / 49) as u8;
            d[5] = (i * 255 / 49) as u8;
        });
        assert_eq!(classify(&still(), &two), Err(UNCLEAR.into()));
        let buttons = series(4, |i, d| d[2] = [0, 1, 3, 0][i]);
        assert_eq!(classify(&still(), &buttons), Err(UNCLEAR.into()));
        // In reports of different numbers as well.
        let apart = [(1, vec![0]), (2, vec![0]), (1, vec![1]), (2, vec![1])];
        assert_eq!(classify(&apart[..2], &apart[2..]), Err(UNCLEAR.into()));
        // A report that comes in two lengths is read as far as both go.
        assert_eq!(classify(&[(3, vec![0, 0, 0])], &[(3, vec![0, 8])]), Ok(Found { report: 3, at: 11, len: 1, mode: HidMode::Button, min: 0, max: 1 }));
    }

    #[test]
    fn learning_goes_by_the_clock() {
        let mut l = Learner::new("X".into());
        let mut last = HashMap::new();
        last.insert(0u8, vec![0u8, 0]);
        assert_eq!(l.tick(9.0), None, "not begun");
        assert_eq!(l.begin(10.0, &last), Some(Phase::Quiet));
        assert_eq!(l.begin(10.1, &last), None);
        l.feed(10.2, 0, &[7, 0]);
        l.feed(10.4, 0, &[6, 0]);
        assert_eq!(l.tick(10.5), None);
        assert_eq!(l.tick(10.75), Some(Phase::Move));
        // Long after, with the first byte shaking on.
        l.feed(14.0, 0, &[7, 0]);
        assert_eq!(l.tick(15.0), None, "nothing was touched yet");
        l.feed(15.0, 0, &[7, 4]);
        l.feed(15.2, 0, &[6, 0]);
        assert_eq!(l.tick(15.7), None);
        l.feed(15.75, 0, &[7, 0]);
        assert_eq!(l.tick(15.85), Some(Phase::Done(Found { report: 0, at: 10, len: 1, mode: HidMode::Button, min: 0, max: 1 })));
        // Nothing at all.
        let mut l = Learner::new("X".into());
        l.begin(0.0, &HashMap::new());
        assert_eq!(l.tick(0.7), Some(Phase::Move));
        assert_eq!(l.tick(20.0), None);
        assert_eq!(l.tick(20.7), Some(Phase::Failed(NOTHING.into())));
        // Moved without an end.
        let mut l = Learner::new("X".into());
        l.begin(0.0, &last);
        l.tick(0.7);
        for i in 0..700 {
            l.feed(1.0 + i as f64 * 0.01, 0, &[0, (i % 256) as u8]);
        }
        assert_eq!(l.tick(7.01), Some(Phase::Done(Found { report: 0, at: 8, len: 8, mode: HidMode::Counter, min: 0, max: 255 })));
    }
}
