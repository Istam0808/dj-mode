//! Recording from the default input (a microphone or line in), for the
//! sampler.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

use crate::engine::EngineError;

/// Record from the default input until `frames(sample_rate)` frames are
/// in or `stop` is set. Blocks; the stream lives and dies on this thread
/// (cpal streams are not `Send` everywhere). Returns the sample rate and
/// interleaved stereo (mono is doubled, channels past two are dropped).
pub fn record_input(frames: impl FnOnce(u32) -> usize, stop: &AtomicBool) -> Result<(u32, Vec<f32>), EngineError> {
    let host = cpal::default_host();
    let device = host.default_input_device().ok_or(EngineError::NoInput)?;
    let supported = device.default_input_config()?;
    let sr = supported.sample_rate();
    let want = frames(sr);
    let config = supported.config();
    let ch = (config.channels as usize).max(1);
    // Two seconds of slack: drained every 20 ms.
    let (tx, mut rx) = rtrb::RingBuffer::<f32>::new(sr as usize * 4);
    let stream = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, &config, ch, tx)?,
        SampleFormat::I16 => build::<i16>(&device, &config, ch, tx)?,
        SampleFormat::I32 => build::<i32>(&device, &config, ch, tx)?,
        SampleFormat::U16 => build::<u16>(&device, &config, ch, tx)?,
        SampleFormat::F64 => build::<f64>(&device, &config, ch, tx)?,
        other => return Err(EngineError::Format(format!("{other:?}"))),
    };
    stream.play()?;

    let mut out = Vec::with_capacity(want * 2);
    let drain = |rx: &mut rtrb::Consumer<f32>, out: &mut Vec<f32>| {
        let n = rx.slots() & !1;
        if let Ok(chunk) = rx.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            out.extend_from_slice(a);
            out.extend_from_slice(b);
            chunk.commit_all();
        }
    };
    // A device that never delivers must not hang the recording.
    let deadline = Instant::now() + Duration::from_secs_f64(want as f64 / sr.max(1) as f64 + 3.0);
    while out.len() < want * 2 && !stop.load(Relaxed) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(20));
        drain(&mut rx, &mut out);
    }
    drop(stream);
    drain(&mut rx, &mut out);
    out.truncate(want * 2);
    Ok((sr, out))
}

/// How much input the live mix keeps buffered, in seconds: enough to ride
/// out the writer's bursts, small enough to keep the voice close.
const LIVE_TARGET_SECS: f64 = 0.06;
/// Most the rate may bend to keep that level (0.5 %: inaudible).
const LIVE_MAX_BEND: f64 = 0.005;

/// The default input, live, for mixing into a recording. The stream runs on
/// a thread of its own until this is dropped.
pub struct LiveInput {
    rx: rtrb::Consumer<f32>,
    pub sample_rate: u32,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    /// Input frames pulled from the ring, and the read position in them.
    buf: VecDeque<[f32; 2]>,
    pos: f64,
    /// Smoothed fill level, in input frames.
    fill: f64,
}

impl LiveInput {
    /// Open the default input.
    pub fn open() -> Result<LiveInput, EngineError> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel();
        let flag = stop.clone();
        let thread = thread::Builder::new()
            .name("live-input".into())
            .spawn(move || {
                let opened = (|| {
                    let host = cpal::default_host();
                    let device = host.default_input_device().ok_or(EngineError::NoInput)?;
                    let supported = device.default_input_config()?;
                    let sr = supported.sample_rate();
                    let config = supported.config();
                    let ch = (config.channels as usize).max(1);
                    let (tx, rx) = rtrb::RingBuffer::<f32>::new(sr as usize * 4);
                    let stream = match supported.sample_format() {
                        SampleFormat::F32 => build::<f32>(&device, &config, ch, tx)?,
                        SampleFormat::I16 => build::<i16>(&device, &config, ch, tx)?,
                        SampleFormat::I32 => build::<i32>(&device, &config, ch, tx)?,
                        SampleFormat::U16 => build::<u16>(&device, &config, ch, tx)?,
                        SampleFormat::F64 => build::<f64>(&device, &config, ch, tx)?,
                        other => return Err(EngineError::Format(format!("{other:?}"))),
                    };
                    stream.play()?;
                    Ok((stream, sr, rx))
                })();
                match opened {
                    Ok((stream, sr, rx)) => {
                        let _ = ready_tx.send(Ok((sr, rx)));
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
        let (sr, rx) = ready_rx.recv_timeout(Duration::from_secs(5)).map_err(|_| EngineError::Device("the input did not open".into()))??;
        let mut live = LiveInput::from_ring(rx, sr);
        live.stop = stop;
        live.thread = Some(thread);
        Ok(live)
    }

    /// A live input fed by hand (tests): push interleaved stereo.
    pub fn pair(sample_rate: u32) -> (rtrb::Producer<f32>, LiveInput) {
        let (tx, rx) = rtrb::RingBuffer::<f32>::new(sample_rate as usize * 4);
        (tx, LiveInput::from_ring(rx, sample_rate))
    }

    fn from_ring(rx: rtrb::Consumer<f32>, sample_rate: u32) -> Self {
        LiveInput {
            rx,
            sample_rate,
            stop: Arc::new(AtomicBool::new(false)),
            thread: None,
            buf: VecDeque::new(),
            pos: 0.0,
            fill: LIVE_TARGET_SECS * sample_rate as f64,
        }
    }

    /// Add the input into `out` (interleaved stereo at `out_sr`), resampled
    /// and kept in step with the output's clock by bending the rate a
    /// little to hold the buffer level.
    pub fn mix_into(&mut self, out: &mut [f32], out_sr: u32, gain: f32) {
        let isr = self.sample_rate as f64;
        let target = LIVE_TARGET_SECS * isr;
        while let (Ok(l), Ok(r)) = (self.rx.pop(), self.rx.pop()) {
            self.buf.push_back([l, r]);
        }
        // Far too much (a stall, or the start): skip ahead.
        let have = self.buf.len() as f64 - self.pos;
        if have > target * 4.0 {
            let drop = (have - target) as usize;
            self.buf.drain(..drop.min(self.buf.len()));
            self.fill = target;
        }
        self.fill += (self.buf.len() as f64 - self.pos - self.fill) * 0.05;
        let bend = ((self.fill - target) / target * 0.01).clamp(-LIVE_MAX_BEND, LIVE_MAX_BEND);
        let step = isr / out_sr.max(1) as f64 * (1.0 + bend);
        for f in out.chunks_exact_mut(2) {
            let i = self.pos as usize;
            if i + 1 >= self.buf.len() {
                // Ran dry: silence until more comes.
                break;
            }
            let t = (self.pos - i as f64) as f32;
            let (a, b) = (self.buf[i], self.buf[i + 1]);
            f[0] += (a[0] + (b[0] - a[0]) * t) * gain;
            f[1] += (a[1] + (b[1] - a[1]) * t) * gain;
            self.pos += step;
        }
        let used = (self.pos as usize).min(self.buf.len().saturating_sub(1));
        self.buf.drain(..used);
        self.pos -= used as f64;
    }
}

impl Drop for LiveInput {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, ch: usize, mut tx: rtrb::Producer<f32>) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let stream = device.build_input_stream::<T, _, _>(
        *config,
        move |data: &[T], _| {
            for f in data.chunks_exact(ch) {
                if tx.slots() < 2 {
                    break;
                }
                let l = f[0].to_sample::<f32>();
                let r = if ch > 1 { f[1].to_sample::<f32>() } else { l };
                let _ = tx.push(l);
                let _ = tx.push(r);
            }
        },
        |err| log::warn!("input stream error: {err}"),
        None,
    )?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 44.1 kHz sine fed in real-time blocks, mixed into 48 kHz output.
    #[test]
    fn live_input_follows_another_rate_without_gaps() {
        let (mut tx, rx) = rtrb::RingBuffer::<f32>::new(44100 * 4);
        let mut live = LiveInput::from_ring(rx, 44100);
        let mut t = 0usize;
        let mut out_all = Vec::new();
        // 20 ms writer bursts for 6 s; the input runs 0.1 % fast.
        for _ in 0..300 {
            for _ in 0..(44100.0 * 1.001 * 0.02) as usize {
                let x = (t as f32 * 440.0 * std::f32::consts::TAU / 44100.0).sin() * 0.5;
                tx.push(x).unwrap();
                tx.push(x).unwrap();
                t += 1;
            }
            let mut out = vec![0.0; 960 * 2];
            live.mix_into(&mut out, 48000, 1.0);
            out_all.extend_from_slice(&out);
        }
        // After the first second: never silent, never a jump.
        let tail: Vec<f32> = out_all[96000..].iter().step_by(2).copied().collect();
        let max_jump = tail.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(max_jump < 0.05, "a click: {max_jump}");
        let quiet = tail.windows(48).filter(|w| w.iter().all(|v| v.abs() < 1e-3)).count();
        assert_eq!(quiet, 0, "dropouts");
        assert!(live.buf.len() < (44100.0 * LIVE_TARGET_SECS * 3.0) as usize, "the buffer stays small: {}", live.buf.len());
    }
}
