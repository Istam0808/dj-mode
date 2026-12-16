//! Timecode vinyl (DVS), relative mode.
//!
//! A control record carries a steady stereo tone whose two channels are a
//! quarter turn apart, so together they draw a circle. How fast the point
//! goes round gives the record's speed; which way, its direction. Where the
//! needle sits on the record is not read: dropping it elsewhere changes
//! nothing (relative mode).

use std::f64::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};
use serde::{Deserialize, Serialize};

use crate::engine::{DeviceInfo, EngineError};
use crate::status::Shared;
use crate::MAX_DECKS;

/// The tone of common control records at 33⅓ rpm, Hz.
pub const TONE_1K: f64 = 1000.0;
pub const TONE_2K: f64 = 2000.0;
pub const TONE_1300: f64 = 1300.0;
/// 45 rpm turns the record (and its tone) this much faster.
pub const RPM_45: f64 = 45.0 / (100.0 / 3.0);

/// Signal present above this level (about −40 dBFS), gone below the lower one.
const LEVEL_ON: f32 = 0.01;
const LEVEL_OFF: f32 = 0.005;
/// Fast speed estimate: follows a scratch.
const FAST_SECS: f64 = 0.002;
/// Slow estimate: steady playback without jitter.
const SLOW_SECS: f64 = 0.03;
/// The fast estimate takes over when it leaves the slow one by this much.
const STEADY: f64 = 0.02;

pub struct Decoder {
    sr: f64,
    /// The tone at normal speed, Hz.
    tone: f64,
    reverse: bool,
    /// DC blockers.
    dc_in: [f32; 2],
    dc_out: [f32; 2],
    dc_r: f32,
    /// Per-channel loudness (for evening out the two channels) and the
    /// overall level, which holds through a slow tone's quiet points.
    power: [f64; 2],
    power_k: f64,
    level: f32,
    level_fall: f32,
    present: bool,
    prev: Option<f64>,
    /// Steps thrown out in a row: one bad sample (a dropout, a click)
    /// must not jolt the speed, but a real change gets through.
    rejected: u8,
    /// Radians per sample: fast and slow.
    fast: f64,
    slow: f64,
    fast_k: f64,
    slow_k: f64,
    /// Calibration: radians turned and samples counted.
    cal: Option<(f64, u64)>,
}

impl Decoder {
    pub fn new(sample_rate: f64, tone: f64, reverse: bool) -> Self {
        let k = |secs: f64| 1.0 - (-1.0 / (secs * sample_rate)).exp();
        Decoder {
            sr: sample_rate,
            tone: tone.max(1.0),
            reverse,
            dc_in: [0.0; 2],
            dc_out: [0.0; 2],
            // About 5 Hz: a record turning slowly still gets through.
            dc_r: (1.0 - TAU * 5.0 / sample_rate) as f32,
            power: [0.0; 2],
            power_k: k(0.2),
            level: 0.0,
            level_fall: (-1.0 / (0.08 * sample_rate)).exp() as f32,
            present: false,
            prev: None,
            rejected: 0,
            fast: 0.0,
            slow: 0.0,
            fast_k: k(FAST_SECS),
            slow_k: k(SLOW_SECS),
            cal: None,
        }
    }

    pub fn set_tone(&mut self, tone: f64, reverse: bool) {
        self.tone = tone.max(1.0);
        self.reverse = reverse;
    }

    /// Feed interleaved stereo (left, right).
    pub fn process(&mut self, frames: &[f32]) {
        for f in frames.chunks_exact(2) {
            self.sample(f[0], f[1]);
        }
    }

    /// Feed one frame.
    #[inline]
    pub fn sample(&mut self, l: f32, r: f32) {
        let mut y = [0.0f32; 2];
        for (c, x) in [l, r].into_iter().enumerate() {
            let o = x - self.dc_in[c] + self.dc_r * self.dc_out[c];
            self.dc_in[c] = x;
            self.dc_out[c] = o;
            y[c] = o;
        }
        let peak = y[0].abs().max(y[1].abs());
        self.level = peak.max(self.level * self.level_fall);
        if self.present {
            self.present = self.level > LEVEL_OFF;
        } else if self.level > LEVEL_ON {
            self.present = true;
        }
        if !self.present {
            self.prev = None;
            self.rejected = 0;
            self.fast = 0.0;
            self.slow = 0.0;
            return;
        }
        // Even out the channels: a worn or badly set up cartridge makes
        // one louder, which bends the circle into an ellipse.
        for (c, v) in y.iter().enumerate() {
            self.power[c] += (*v as f64 * *v as f64 - self.power[c]) * self.power_k;
        }
        let gl = 1.0 / self.power[0].sqrt().max(1e-6);
        let gr = 1.0 / self.power[1].sqrt().max(1e-6);
        let angle = (y[1] as f64 * gr).atan2(y[0] as f64 * gl);
        if let Some(p) = self.prev {
            let mut d = angle - p;
            if d > std::f64::consts::PI {
                d -= TAU;
            } else if d < -std::f64::consts::PI {
                d += TAU;
            }
            // Leave the steps as they are otherwise: their sum is exactly
            // how far the record turned, so noise cancels out.
            let d = if (d - self.fast).abs() > self.normal().max(self.fast.abs()) && self.rejected < 2 {
                self.rejected += 1;
                self.fast
            } else {
                self.rejected = 0;
                d
            };
            self.fast += (d - self.fast) * self.fast_k;
            self.slow += (self.fast - self.slow) * self.slow_k;
            if (self.fast - self.slow).abs() > STEADY * self.slow.abs().max(0.2 * self.normal()) {
                self.slow = self.fast;
            }
            if let Some((sum, n)) = &mut self.cal {
                *sum += d;
                *n += 1;
            }
        }
        self.prev = Some(angle);
    }

    /// Radians per sample at normal speed.
    fn normal(&self) -> f64 {
        TAU * self.tone / self.sr
    }

    /// The record's speed: 1 is normal, negative is backwards, 0 when it
    /// stands or the needle is up.
    pub fn speed(&self) -> f64 {
        if !self.present {
            return 0.0;
        }
        let s = self.slow / self.normal();
        if self.reverse {
            -s
        } else {
            s
        }
    }

    /// Peak level of the tone, 0 … 1.
    pub fn level(&self) -> f32 {
        self.level
    }

    pub fn present(&self) -> bool {
        self.present
    }

    /// Start measuring the tone (the record playing forward at 0 % pitch).
    pub fn calibrate_start(&mut self) {
        self.cal = Some((0.0, 0));
    }

    /// The tone measured since `calibrate_start`, Hz, and whether the
    /// channels run the other way round. None if too little was heard.
    pub fn calibrate_end(&mut self) -> Option<(f64, bool)> {
        let (sum, n) = self.cal.take()?;
        if (n as f64) < self.sr * 0.5 {
            return None;
        }
        let hz = sum / n as f64 * self.sr / TAU;
        (hz.abs() > 100.0).then_some((hz.abs(), hz < 0.0))
    }
}

// --------------------------------------------------------------- input --

/// Timecode settings of one deck.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimecodeDeck {
    /// First input channel of the deck's pair (0: inputs 1–2), or off.
    pub input: Option<u16>,
    /// The record's tone at 33⅓ rpm, Hz.
    pub tone: f64,
    pub rpm45: bool,
    /// The channels run the other way round (calibrating finds out).
    pub reverse: bool,
}

impl Default for TimecodeDeck {
    fn default() -> Self {
        TimecodeDeck { input: None, tone: TONE_1K, rpm45: false, reverse: false }
    }
}

impl TimecodeDeck {
    fn tone_now(&self) -> f64 {
        self.tone * if self.rpm45 { RPM_45 } else { 1.0 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct TimecodeConfig {
    /// Input device; none: the system's default input.
    pub device: Option<String>,
    pub decks: Vec<TimecodeDeck>,
}

impl TimecodeConfig {
    /// Some deck listens to a record.
    pub fn active(&self) -> bool {
        self.decks.iter().any(|d| d.input.is_some())
    }

    /// Input channels needed.
    fn channels(&self) -> u16 {
        self.decks.iter().filter_map(|d| d.input).map(|c| c + 2).max().unwrap_or(2)
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimecodeInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
}

enum Ctl {
    CalStart(usize),
    CalEnd(usize),
}

type CalResult = (usize, Option<(f64, bool)>);

/// The input timecode records come in on. Runs on a thread of its own until
/// dropped; the decks leave timecode mode then.
pub struct TimecodeInput {
    pub info: TimecodeInfo,
    shared: Arc<Shared>,
    ctl: Mutex<(rtrb::Producer<Ctl>, rtrb::Consumer<CalResult>)>,
    error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl TimecodeInput {
    pub(crate) fn open(cfg: &TimecodeConfig, shared: Arc<Shared>) -> Result<TimecodeInput, EngineError> {
        let (ctl_tx, ctl_rx) = rtrb::RingBuffer::<Ctl>::new(16);
        let (res_tx, res_rx) = rtrb::RingBuffer::<CalResult>::new(16);
        let error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let (cfg2, shared2, error2, flag) = (cfg.clone(), shared.clone(), error.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name("timecode".into())
            .spawn(move || {
                match open_stream(&cfg2, shared2, ctl_rx, res_tx, error2) {
                    Ok((stream, info)) => {
                        let _ = ready_tx.send(Ok(info));
                        while !flag.load(Relaxed) {
                            thread::sleep(Duration::from_millis(50));
                        }
                        drop(stream);
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            })
            .map_err(|e| EngineError::Device(e.to_string()))?;
        let info = ready_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| EngineError::Device("вход не открылся".into()))??;
        Ok(TimecodeInput { info, shared, ctl: Mutex::new((ctl_tx, res_rx)), error, stop, thread: Some(thread) })
    }

    /// Measure the record on `deck` for `secs` (it must play forward at
    /// 0 % pitch): the tone at 33⅓ rpm (as set for the deck) and whether
    /// the channels run the other way round.
    pub fn calibrate(&self, deck: usize, secs: f64) -> Option<(f64, bool)> {
        let mut ctl = self.ctl.lock().unwrap();
        while ctl.1.pop().is_ok() {}
        ctl.0.push(Ctl::CalStart(deck)).ok()?;
        thread::sleep(Duration::from_secs_f64(secs));
        ctl.0.push(Ctl::CalEnd(deck)).ok()?;
        let until = Instant::now() + Duration::from_secs(2);
        while Instant::now() < until {
            if let Ok((d, r)) = ctl.1.pop() {
                if d == deck {
                    return r;
                }
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }

    /// The stream broke (device unplugged, …).
    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }
}

impl Drop for TimecodeInput {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        for d in &self.shared.decks {
            d.timecode.set(f64::NAN);
            d.timecode_level.store(0, Relaxed);
        }
    }
}

/// Input devices on the default host.
pub fn input_devices() -> Vec<DeviceInfo> {
    let host = cpal::default_host();
    let default = host.default_input_device().map(|d| d.to_string());
    let Ok(devices) = host.input_devices() else { return Vec::new() };
    devices
        .filter_map(|d| {
            let name = d.to_string();
            let ranges: Vec<_> = d.supported_input_configs().ok()?.collect();
            let max_channels = ranges.iter().map(|r| r.channels()).max()?;
            let sample_rates = [44100, 48000, 88200, 96000].into_iter().filter(|&r| ranges.iter().any(|c| c.contains_rate(r))).collect();
            Some(DeviceInfo { is_default: default.as_deref() == Some(name.as_str()), name, max_channels, sample_rates })
        })
        .collect()
}

fn open_stream(
    cfg: &TimecodeConfig,
    shared: Arc<Shared>,
    ctl: rtrb::Consumer<Ctl>,
    res: rtrb::Producer<CalResult>,
    error: Arc<Mutex<Option<String>>>,
) -> Result<(cpal::Stream, TimecodeInfo), EngineError> {
    let host = cpal::default_host();
    let device = match &cfg.device {
        Some(name) => host.input_devices()?.find(|d| d.to_string() == *name),
        None => host.default_input_device(),
    }
    .ok_or(EngineError::NoInput)?;
    let name = device.to_string();
    let want = cfg.channels();
    let default = device.default_input_config()?;
    let rate = default.sample_rate();
    let rank = |f: SampleFormat| match f {
        SampleFormat::F32 => 0,
        SampleFormat::I32 => 1,
        SampleFormat::I16 => 2,
        _ => 9,
    };
    // Enough channels at the device's own rate, as few extra as possible.
    let supported = device
        .supported_input_configs()?
        .filter(|r| r.channels() >= want && rank(r.sample_format()) < 9 && r.contains_rate(rate))
        .min_by_key(|r| (r.channels(), rank(r.sample_format())))
        .map(|r| r.with_sample_rate(rate))
        .ok_or_else(|| EngineError::Device(format!("у «{name}» нет {want} входов")))?;
    let config = supported.config();
    let sr = config.sample_rate as f64;
    let decoders: Vec<Option<(usize, Decoder)>> = (0..MAX_DECKS)
        .map(|i| {
            let d = cfg.decks.get(i)?;
            Some((d.input? as usize, Decoder::new(sr, d.tone_now(), d.reverse)))
        })
        .collect();
    for (i, d) in decoders.iter().enumerate() {
        shared.decks[i].timecode.set(if d.is_some() { 0.0 } else { f64::NAN });
    }
    let run = Runner { ch: config.channels as usize, decoders, shared, ctl, res };
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, run, error)?,
        SampleFormat::I32 => build::<i32>(&device, &config, run, error)?,
        SampleFormat::I16 => build::<i16>(&device, &config, run, error)?,
        other => return Err(EngineError::Format(format!("{other:?}"))),
    };
    stream.play()?;
    Ok((stream, TimecodeInfo { device: name, sample_rate: config.sample_rate, channels: config.channels }))
}

/// What the input callback owns.
struct Runner {
    ch: usize,
    /// Per deck: its first channel and its decoder.
    decoders: Vec<Option<(usize, Decoder)>>,
    shared: Arc<Shared>,
    ctl: rtrb::Consumer<Ctl>,
    res: rtrb::Producer<CalResult>,
}

impl Runner {
    fn run<T>(&mut self, data: &[T])
    where
        f32: FromSample<T>,
        T: SizedSample,
    {
        while let Ok(c) = self.ctl.pop() {
            match c {
                Ctl::CalStart(d) => {
                    if let Some(Some((_, dec))) = self.decoders.get_mut(d) {
                        dec.calibrate_start();
                    }
                }
                Ctl::CalEnd(d) => {
                    let r = self.decoders.get_mut(d).and_then(|x| x.as_mut()).and_then(|(_, dec)| dec.calibrate_end());
                    let _ = self.res.push((d, r));
                }
            }
        }
        for f in data.chunks_exact(self.ch) {
            for (c, dec) in self.decoders.iter_mut().flatten() {
                dec.sample(f[*c].to_sample::<f32>(), f[*c + 1].to_sample::<f32>());
            }
        }
        for (i, d) in self.decoders.iter().enumerate() {
            if let Some((_, dec)) = d {
                self.shared.decks[i].timecode.set(dec.speed());
                self.shared.decks[i].timecode_level.store(dec.level().to_bits(), Relaxed);
            }
        }
    }
}

fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, mut run: Runner, error: Arc<Mutex<Option<String>>>) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let stream = device.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], _| run.run(data),
        move |err| {
            log::warn!("timecode input error: {err}");
            if let Ok(mut e) = error.lock() {
                *e = Some(err.to_string());
            }
        },
        None,
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: f64 = 48000.0;

    /// A record played at `speed(t)`: the tone's phase, sampled.
    fn record(secs: f64, tone: f64, speed: impl Fn(f64) -> f64, mut shape: impl FnMut(f64, f64) -> (f32, f32)) -> Vec<f32> {
        let mut out = Vec::new();
        let mut phase = 0.0f64;
        let n = (secs * SR) as usize;
        for i in 0..n {
            let t = i as f64 / SR;
            phase += TAU * tone * speed(t) / SR;
            let (l, r) = shape(t, phase);
            out.push(l);
            out.push(r);
        }
        out
    }

    fn clean(_: f64, p: f64) -> (f32, f32) {
        ((p.cos() * 0.5) as f32, (p.sin() * 0.5) as f32)
    }

    /// Speeds read every `block` frames, as the audio thread would.
    fn read(d: &mut Decoder, signal: &[f32], block: usize) -> Vec<f64> {
        signal.chunks(block * 2).map(|c| {
            d.process(c);
            d.speed()
        }).collect()
    }

    #[test]
    fn steady_pitch_and_reverse() {
        for (speed, tone) in [(1.0, TONE_1K), (1.08, TONE_1K), (-1.0, TONE_1K), (0.92, TONE_2K), (1.0, TONE_1300 * RPM_45)] {
            let mut d = Decoder::new(SR, tone, false);
            let s = read(&mut d, &record(1.0, tone, |_| speed, clean), 256);
            let last = s[s.len() - 1];
            assert!((last - speed).abs() < 0.001, "{speed} at {tone} Hz: {last}");
        }
        let mut d = Decoder::new(SR, TONE_1K, true);
        let s = read(&mut d, &record(0.5, TONE_1K, |_| 1.0, clean), 256);
        assert!((s[s.len() - 1] + 1.0).abs() < 0.001, "channels the other way round");
    }

    #[test]
    fn needle_dropped_on_a_spinning_record() {
        for speed in [1.0, -1.0, 1.3] {
            let mut d = Decoder::new(SR, TONE_1K, false);
            let s = read(&mut d, &record(0.1, TONE_1K, |_| speed, clean), 48);
            // Within 20 ms (20 blocks of 1 ms) it plays at the right speed.
            let at = s.iter().position(|v| (v - speed).abs() < 0.02 * speed.abs()).unwrap_or(usize::MAX);
            assert!(at <= 20, "{speed}: {at} ms");
            assert!(s[20..].iter().all(|v| (v - speed).abs() < 0.02 * speed.abs()), "{speed}: stays");
        }
    }

    #[test]
    fn silence_and_needle_up() {
        let mut d = Decoder::new(SR, TONE_1K, false);
        // Plays, then the needle is lifted (hiss only).
        let mut sig = record(0.5, TONE_1K, |_| 1.0, clean);
        let mut seed = 1u32;
        for _ in 0..(SR as usize / 2) {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let n = ((seed >> 9) as f32 / (1 << 23) as f32 - 0.5) * 0.002;
            sig.push(n);
            sig.push(-n);
        }
        let s = read(&mut d, &sig, 256);
        assert!((s[s.len() / 2 - 5] - 1.0).abs() < 0.01);
        assert_eq!(s[s.len() - 1], 0.0, "stopped");
        assert!(!d.present());
    }

    /// One channel quieter, a little out of quarter, the tone's level
    /// wobbling (control records carry data that way) and some noise.
    #[test]
    fn a_crooked_signal_still_plays_steady() {
        let mut seed = 7u32;
        let mut noise = move || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            ((seed >> 9) as f64 / (1 << 23) as f64 - 0.5) * 0.01
        };
        let sig = record(2.0, TONE_1K, |_| 1.0, |_, p| {
            let am = 1.0 + 0.2 * (p / 7.3).sin().signum();
            ((p.cos() * 0.4 * am + noise()) as f32, ((p + 0.15).sin() * 0.25 * am + noise()) as f32)
        });
        let mut d = Decoder::new(SR, TONE_1K, false);
        let s = read(&mut d, &sig, 256);
        let tail = &s[s.len() / 2..];
        let mean = tail.iter().sum::<f64>() / tail.len() as f64;
        let worst = tail.iter().map(|v| (v - mean).abs()).fold(0.0, f64::max);
        assert!((mean - 1.0).abs() < 0.002, "mean {mean}");
        assert!(worst < 0.003, "jitter {worst}");
    }

    #[test]
    fn follows_a_scratch() {
        // Back and forth at 4 Hz, up to twice normal speed either way.
        let speed = |t: f64| 2.0 * (TAU * 4.0 * t).sin();
        let mut d = Decoder::new(SR, TONE_1K, false);
        let sig = record(1.0, TONE_1K, speed, clean);
        let s = read(&mut d, &sig, 64);
        let err: f64 = s.iter().enumerate().skip(100).map(|(i, v)| {
            // Compare with the speed a little earlier (the decoder lags a bit).
            let t = (i as f64 + 1.0) * 64.0 / SR - 0.003;
            (v - speed(t)).powi(2)
        }).sum::<f64>() / (s.len() - 100) as f64;
        assert!(err.sqrt() < 0.1, "rms error {}", err.sqrt());
    }

    /// The input callback: four channels, deck B's record on 3–4 (deck A's
    /// input is silent), calibration asked for through the queue.
    #[test]
    fn the_input_callback_feeds_the_decks() {
        let shared = Arc::new(Shared::default());
        let (mut ctl_tx, ctl_rx) = rtrb::RingBuffer::<Ctl>::new(16);
        let (res_tx, mut res_rx) = rtrb::RingBuffer::<CalResult>::new(16);
        let decoders = vec![Some((0, Decoder::new(SR, TONE_1K, false))), Some((2, Decoder::new(SR, TONE_2K, false))), None, None];
        let mut run = Runner { ch: 4, decoders, shared: shared.clone(), ctl: ctl_rx, res: res_tx };
        let stereo = record(1.0, TONE_2K, |_| 1.05, clean);
        let quad: Vec<f32> = stereo.chunks(2).flat_map(|f| [0.0, 0.0, f[0], f[1]]).collect();
        let mut chunks = quad.chunks(512 * 4);
        for c in chunks.by_ref().take(40) {
            run.run(c);
        }
        ctl_tx.push(Ctl::CalStart(1)).unwrap();
        for c in chunks {
            run.run(c);
        }
        ctl_tx.push(Ctl::CalEnd(1)).unwrap();
        // A stray frame of silence (a dropout) must not jolt the speed.
        run.run(&[0.0; 4]);
        assert!((shared.decks[1].timecode.get() - 1.05).abs() < 0.002, "{}", shared.decks[1].timecode.get());
        assert_eq!(shared.decks[0].timecode.get(), 0.0, "deck A: no signal, stands");
        assert!(shared.decks[2].timecode.get().is_nan(), "deck C: not in use");
        let (d, r) = res_rx.pop().unwrap();
        let (hz, rev) = r.unwrap();
        assert!(d == 1 && (hz - 2100.0).abs() < 1.0 && !rev, "{hz}");
    }

    #[test]
    fn calibration_finds_the_tone_and_direction() {
        let mut d = Decoder::new(SR, TONE_1K, false);
        d.process(&record(0.2, 1012.0, |_| 1.0, clean));
        d.calibrate_start();
        d.process(&record(1.0, 1012.0, |_| 1.0, clean));
        let (hz, rev) = d.calibrate_end().unwrap();
        assert!((hz - 1012.0).abs() < 0.5 && !rev, "{hz}");
        d.calibrate_start();
        d.process(&record(1.0, 1012.0, |_| -1.0, clean));
        assert!(d.calibrate_end().unwrap().1, "the other way round");
        d.calibrate_start();
        d.process(&record(0.1, 1012.0, |_| 1.0, clean));
        assert!(d.calibrate_end().is_none(), "too short");
    }
}
