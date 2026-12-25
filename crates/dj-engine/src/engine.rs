//! Public engine handle: owns the output stream (on its own thread, since
//! cpal streams are not `Send` on every platform), the command queue and the
//! shared status.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, FromSample, SampleFormat, SizedSample, SupportedBufferSize};
use crossbeam_channel::{bounded, select, unbounded, Receiver, Sender};
use serde::{Deserialize, Serialize};

use crate::announce::AnnounceCmd;
use crate::command::{Command, CueSet, DeckCmd, MixerCmd, Routing};
use crate::core::{Core, BLOCK};
use crate::sampler::SamplerCmd;
use crate::status::{EngineSnapshot, Shared};

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("no audio output device found")]
    NoDevice,
    #[error("no audio input (microphone) found")]
    NoInput,
    #[error("audio device error: {0}")]
    Device(String),
    #[error("the device's sample format {0} is not supported")]
    Format(String),
    #[error("the audio thread is not responding")]
    Thread,
}

impl From<cpal::Error> for EngineError {
    fn from(e: cpal::Error) -> Self {
        EngineError::Device(e.to_string())
    }
}

/// User-chosen audio settings. `None` means "system default".
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AudioConfig {
    pub device: Option<String>,
    pub sample_rate: Option<u32>,
    /// Frames per callback; smaller = lower latency, more CPU.
    pub buffer_size: Option<u32>,
    pub routing: Routing,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub name: String,
    pub max_channels: u16,
    pub sample_rates: Vec<u32>,
    pub is_default: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamInfo {
    pub device: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_size: Option<u32>,
    pub format: String,
}

enum Ctl {
    Open(AudioConfig, Sender<Result<StreamInfo, EngineError>>),
    Close,
}

pub struct Engine {
    tx: Mutex<rtrb::Producer<Command>>,
    shared: Arc<Shared>,
    pub(crate) core: Arc<Mutex<Core>>,
    ctl: Sender<Ctl>,
    /// Where taps wait that were dropped before the engine let go of them.
    left: Sender<rtrb::Consumer<f32>>,
    info: Arc<Mutex<Option<StreamInfo>>>,
}

/// Automatic reopen attempts allowed within [`RECOVER_WINDOW`] before the
/// engine gives up and reports the error, so two programs fighting over a
/// device's sample rate cannot loop forever.
const MAX_RECOVERIES: usize = 4;
const RECOVER_WINDOW: Duration = Duration::from_secs(20);
/// Let the system finish switching before reopening.
const RECOVER_DELAY: Duration = Duration::from_millis(400);

const COMMON_RATES: [u32; 4] = [44100, 48000, 88200, 96000];

/// Samples of master the recorder may fall behind by: 8 s of stereo at 96 kHz.
const RECORD_BUFFER: usize = 96000 * 2 * 8;

/// The recorder's end of the master copy. The buffer is freed by whoever
/// lets go of it last, and that must not be the audio thread: dropped while
/// the engine still has its end, this one is kept until it has not.
pub struct RecordTap {
    /// (There until it is dropped.)
    rx: Option<rtrb::Consumer<f32>>,
    left: Option<Sender<rtrb::Consumer<f32>>>,
}

impl Drop for RecordTap {
    fn drop(&mut self) {
        // (Once the engine has let go, that stays so.)
        if let (Some(rx), Some(left)) = (self.rx.take().filter(|rx| !rx.is_abandoned()), &self.left) {
            let _ = left.send(rx);
        }
    }
}

/// Free those of the taps left behind that the engine has let go of.
pub(crate) fn sweep(taps: &mut Vec<rtrb::Consumer<f32>>, left: &Receiver<rtrb::Consumer<f32>>) {
    taps.extend(left.try_iter());
    taps.retain(|rx| !rx.is_abandoned());
}

impl RecordTap {
    /// A tap and the producer that feeds it (the engine's end).
    pub fn pair(capacity: usize) -> (rtrb::Producer<f32>, RecordTap) {
        let (tx, rx) = rtrb::RingBuffer::<f32>::new(capacity);
        (tx, RecordTap { rx: Some(rx), left: None })
    }

    /// One that waits at `left` if it is dropped too early.
    pub(crate) fn kept(capacity: usize, left: Sender<rtrb::Consumer<f32>>) -> (rtrb::Producer<f32>, RecordTap) {
        let (tx, mut tap) = RecordTap::pair(capacity);
        tap.left = Some(left);
        (tx, tap)
    }

    /// Append up to `max` samples (interleaved stereo) that have arrived.
    pub fn drain(&mut self, out: &mut Vec<f32>, max: usize) -> usize {
        let Some(rx) = &mut self.rx else { return 0 };
        let n = rx.slots().min(max) & !1;
        if n == 0 {
            return 0;
        }
        match rx.read_chunk(n) {
            Ok(chunk) => {
                let (a, b) = chunk.as_slices();
                out.extend_from_slice(a);
                out.extend_from_slice(b);
                chunk.commit_all();
                n
            }
            Err(_) => 0,
        }
    }

    /// The engine has stopped feeding it (stopped, or the stream changed).
    /// Anything still buffered can be drained.
    pub fn closed(&self) -> bool {
        self.rx.as_ref().is_none_or(|rx| rx.is_abandoned())
    }

    /// There is no room for another block: sound has been lost since the
    /// last drain, or is about to be.
    pub fn full(&self) -> bool {
        self.rx.as_ref().is_some_and(|rx| rx.buffer().capacity() - rx.slots() < BLOCK * 2)
    }
}

impl Engine {
    /// Create the engine. No device is opened until [`Engine::open`].
    pub fn new() -> Self {
        let (tx, rx) = rtrb::RingBuffer::<Command>::new(4096);
        let (gtx, mut grx) = rtrb::RingBuffer::<crate::core::Garbage>::new(256);
        let shared = Arc::new(Shared::default());
        let core = Arc::new(Mutex::new(Core::new(rx, gtx, shared.clone())));
        let (left, left_rx) = unbounded();

        // Frees tracks, stems and taps the audio thread let go of.
        thread::Builder::new()
            .name("dj-engine-gc".into())
            .spawn(move || {
                let mut taps = Vec::new();
                loop {
                    while let Ok(t) = grx.pop() {
                        drop(t);
                    }
                    sweep(&mut taps, &left_rx);
                    if grx.is_abandoned() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(200));
                }
            })
            .expect("spawn gc thread");

        let (ctl, ctl_rx) = bounded::<Ctl>(4);
        let info = Arc::new(Mutex::new(None));
        let device = DeviceThread {
            core: core.clone(),
            shared: shared.clone(),
            info: info.clone(),
            stream: None,
            config: None,
            recoveries: Vec::new(),
        };
        thread::Builder::new()
            .name("dj-engine-device".into())
            .spawn(move || device.run(ctl_rx))
            .expect("spawn device thread");

        Engine { tx: Mutex::new(tx), shared, core, ctl, left, info }
    }

    /// Open (or reopen) the output device. If the stream later breaks
    /// (device unplugged, sample rate changed by another program) the
    /// engine reopens it with the same settings by itself.
    pub fn open(&self, cfg: &AudioConfig) -> Result<StreamInfo, EngineError> {
        let (rtx, rrx) = bounded(1);
        self.ctl.send(Ctl::Open(cfg.clone(), rtx)).map_err(|_| EngineError::Thread)?;
        rrx.recv_timeout(Duration::from_secs(10)).map_err(|_| EngineError::Thread)?
    }

    pub fn close(&self) {
        let _ = self.ctl.send(Ctl::Close);
    }

    pub fn stream_info(&self) -> Option<StreamInfo> {
        self.info.lock().unwrap().clone()
    }

    /// Queue a command for the audio thread. Returns false if the queue is
    /// full (which means the audio thread is stalled).
    pub fn send(&self, cmd: Command) -> bool {
        self.tx.lock().unwrap().push(cmd).is_ok()
    }

    pub fn deck(&self, deck: usize, cmd: DeckCmd) -> bool {
        self.send(Command::Deck(deck, cmd))
    }

    /// Put deck `from`'s track on deck `to`: same place, same tempo, in sync.
    pub fn clone_deck(&self, from: usize, to: usize) -> bool {
        self.send(Command::CloneDeck { from, to })
    }

    /// Restore a track's stored cue points on a deck, if it still holds it.
    pub fn restore_cues(&self, deck: usize, track_id: u64, cues: &CueSet) -> bool {
        cues.points().all(|point| self.deck(deck, DeckCmd::RestoreCue { track_id, point }))
    }

    pub fn mixer(&self, cmd: MixerCmd) -> bool {
        self.send(Command::Mixer(cmd))
    }

    pub fn sampler(&self, cmd: SamplerCmd) -> bool {
        self.send(Command::Sampler(cmd))
    }

    pub fn announce(&self, cmd: AnnounceCmd) -> bool {
        self.send(Command::Announce(cmd))
    }

    fn tap(&self, start: impl FnOnce(rtrb::Producer<f32>) -> Command) -> Option<RecordTap> {
        let (tx, tap) = RecordTap::kept(RECORD_BUFFER, self.left.clone());
        self.send(start(tx)).then_some(tap)
    }

    /// Start copying the master out for recording. `None` if the command
    /// queue is full.
    pub fn record_start(&self) -> Option<RecordTap> {
        self.tap(|tx| Command::Record(Some(tx)))
    }

    pub fn record_stop(&self) -> bool {
        self.send(Command::Record(None))
    }

    /// Start copying the master out for a live stream; the tap closes when
    /// the audio restarts (take up a new one). `None` if the queue is full.
    pub fn broadcast_start(&self) -> Option<RecordTap> {
        self.tap(|tx| Command::Broadcast(Some(tx)))
    }

    pub fn broadcast_stop(&self) -> bool {
        self.send(Command::Broadcast(None))
    }

    /// Start copying the master out for a video (its file, a live one, or
    /// both), beside a recording and a stream; the tap closes when the audio
    /// restarts (take up a new one). `None` if the queue is full.
    pub fn video_tap_start(&self) -> Option<RecordTap> {
        self.tap(|tx| Command::VideoTap(Some(tx)))
    }

    pub fn video_tap_stop(&self) -> bool {
        self.send(Command::VideoTap(None))
    }

    /// Take `beats` beats of the master, from the next beat, for a loop
    /// sample. The tap closes when they are in.
    pub fn capture_start(&self, beats: f64) -> Option<RecordTap> {
        self.tap(|tx| Command::Capture(Some((tx, beats))))
    }

    pub fn capture_stop(&self) -> bool {
        self.send(Command::Capture(None))
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        self.shared.snapshot()
    }

    /// Run the mixer without a device (tests, offline rendering).
    pub fn render_offline(&self, sample_rate: u32, out: &mut [f32]) {
        let mut core = self.core.lock().unwrap();
        core.set_format(sample_rate as f64, 2);
        core.process(out);
    }

    /// Start listening to timecode records on an input; the decks it names
    /// follow them until the returned handle is dropped.
    pub fn timecode_open(&self, cfg: &crate::timecode::TimecodeConfig) -> Result<crate::timecode::TimecodeInput, EngineError> {
        crate::timecode::TimecodeInput::open(cfg, self.shared.clone())
    }

    /// What the needle's place does to `deck`; the input stays open. (Only a
    /// record with a code has a place: the others play as relative.)
    pub fn timecode_mode(&self, deck: usize, mode: crate::timecode::TimecodeMode) {
        if let Some(d) = self.shared.decks.get(deck) {
            d.timecode_mode.store(mode as u8, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Output devices on the default host.
    pub fn devices() -> Vec<DeviceInfo> {
        let host = cpal::default_host();
        let default = host.default_output_device().map(|d| d.to_string());
        let Ok(devices) = host.output_devices() else { return Vec::new() };
        devices
            .filter_map(|d| {
                let name = d.to_string();
                let ranges: Vec<_> = d.supported_output_configs().ok()?.collect();
                let max_channels = ranges.iter().map(|r| r.channels()).max()?;
                let sample_rates = COMMON_RATES
                    .into_iter()
                    .filter(|&r| ranges.iter().any(|c| c.contains_rate(r)))
                    .collect();
                Some(DeviceInfo {
                    is_default: default.as_deref() == Some(name.as_str()),
                    name,
                    max_channels,
                    sample_rates,
                })
            })
            .collect()
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self::new()
    }
}

/// Owns the cpal stream; runs on its own thread.
struct DeviceThread {
    core: Arc<Mutex<Core>>,
    shared: Arc<Shared>,
    info: Arc<Mutex<Option<StreamInfo>>>,
    stream: Option<cpal::Stream>,
    /// Settings of the stream that should be running, for recovery.
    config: Option<AudioConfig>,
    recoveries: Vec<Instant>,
}

impl DeviceThread {
    fn run(mut self, ctl: Receiver<Ctl>) {
        // Stream error callbacks ask for a reopen through this channel.
        let (broken_tx, broken_rx) = bounded::<()>(1);
        loop {
            select! {
                recv(ctl) -> msg => match msg {
                    Ok(Ctl::Open(cfg, reply)) => {
                        self.recoveries.clear();
                        let res = self.open(&cfg, &broken_tx);
                        self.config = Some(cfg);
                        let _ = reply.send(res);
                    }
                    Ok(Ctl::Close) => {
                        self.config = None;
                        self.close();
                    }
                    Err(_) => break,
                },
                recv(broken_rx) -> _ => self.recover(&broken_tx, &broken_rx),
            }
        }
    }

    fn close(&mut self) {
        drop(self.stream.take());
        self.shared.running.store(false, Relaxed);
        *self.info.lock().unwrap() = None;
    }

    fn open(&mut self, cfg: &AudioConfig, broken: &Sender<()>) -> Result<StreamInfo, EngineError> {
        // Release the old device before opening the new one.
        self.close();
        match open_stream(cfg, &self.core, &self.shared, broken.clone()) {
            Ok((s, info)) => {
                self.stream = Some(s);
                self.shared.running.store(true, Relaxed);
                *self.shared.error.lock().unwrap() = None;
                *self.info.lock().unwrap() = Some(info.clone());
                Ok(info)
            }
            Err(e) => {
                *self.shared.error.lock().unwrap() = Some(e.to_string());
                Err(e)
            }
        }
    }

    fn recover(&mut self, broken_tx: &Sender<()>, broken_rx: &Receiver<()>) {
        let Some(cfg) = self.config.clone() else { return };
        thread::sleep(RECOVER_DELAY);
        // One reopen covers every error reported meanwhile.
        while broken_rx.try_recv().is_ok() {}

        let now = Instant::now();
        self.recoveries.retain(|t| now.duration_since(*t) < RECOVER_WINDOW);
        if self.recoveries.len() >= MAX_RECOVERIES {
            log::error!("audio device keeps failing; giving up until settings are applied again");
            self.close();
            *self.shared.error.lock().unwrap() =
                Some("the audio device keeps changing; open the audio settings and apply".into());
            return;
        }
        self.recoveries.push(now);
        match self.open(&cfg, broken_tx) {
            Ok(info) => log::info!(
                "audio stream reopened on {} at {} Hz",
                info.device,
                info.sample_rate
            ),
            Err(e) => log::warn!("could not reopen the audio stream: {e}"),
        }
    }
}

fn open_stream(
    cfg: &AudioConfig,
    core: &Arc<Mutex<Core>>,
    shared: &Arc<Shared>,
    broken: Sender<()>,
) -> Result<(cpal::Stream, StreamInfo), EngineError> {
    let host = cpal::default_host();
    let device = match &cfg.device {
        Some(name) => host
            .output_devices()?
            .find(|d| d.to_string() == *name)
            .or_else(|| host.default_output_device()),
        None => host.default_output_device(),
    }
    .ok_or(EngineError::NoDevice)?;
    let name = device.to_string();

    let default = device.default_output_config()?;
    let rate = cfg.sample_rate.unwrap_or(default.sample_rate());
    let want_channels = cfg.routing.channels();

    // Prefer: the requested rate, the right channel count, then float output.
    let ranges: Vec<_> = device.supported_output_configs()?.collect();
    let format_rank = |f: SampleFormat| match f {
        SampleFormat::F32 => 0,
        SampleFormat::I32 => 1,
        SampleFormat::I16 => 2,
        SampleFormat::F64 => 3,
        _ => 9,
    };
    let best = ranges
        .iter()
        .filter(|r| format_rank(r.sample_format()) < 9)
        .min_by_key(|r| {
            let rate_miss = if r.contains_rate(rate) { 0 } else { 1 };
            let ch = r.channels();
            let ch_miss = if ch == want_channels {
                0
            } else if ch > want_channels {
                1 + (ch - want_channels) as u32
            } else {
                100 + (want_channels - ch) as u32
            };
            (rate_miss, ch_miss, format_rank(r.sample_format()))
        })
        .cloned();
    let supported = match best {
        Some(r) if r.contains_rate(rate) => r.with_sample_rate(rate),
        Some(r) if r.contains_rate(default.sample_rate()) => r.with_sample_rate(default.sample_rate()),
        Some(r) => r.with_max_sample_rate(),
        None => default,
    };

    let mut config = supported.config();
    let mut buffer = None;
    if let Some(want) = cfg.buffer_size {
        if let SupportedBufferSize::Range { min, max } = supported.buffer_size() {
            let n = want.clamp(*min, *max);
            config.buffer_size = BufferSize::Fixed(n);
            buffer = Some(n);
        }
    }

    {
        let mut c = core.lock().unwrap();
        c.set_format(config.sample_rate as f64, config.channels as usize);
        c.set_routing(cfg.routing);
    }
    shared.sample_rate.store(config.sample_rate, Relaxed);

    let fmt = supported.sample_format();
    let stream = match fmt {
        SampleFormat::F32 => build::<f32>(&device, config, core, shared, broken)?,
        SampleFormat::I32 => build::<i32>(&device, config, core, shared, broken)?,
        SampleFormat::I16 => build::<i16>(&device, config, core, shared, broken)?,
        SampleFormat::F64 => build::<f64>(&device, config, core, shared, broken)?,
        other => return Err(EngineError::Format(format!("{other:?}"))),
    };
    stream.play()?;

    let info = StreamInfo {
        device: name,
        sample_rate: config.sample_rate,
        channels: config.channels,
        buffer_size: buffer.or_else(|| stream.buffer_size().ok()),
        format: format!("{fmt:?}"),
    };
    Ok((stream, info))
}

fn build<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    core: &Arc<Mutex<Core>>,
    shared: &Arc<Shared>,
    broken: Sender<()>,
) -> Result<cpal::Stream, EngineError>
where
    T: SizedSample + FromSample<f32>,
{
    let ch = config.channels as usize;
    let sr = config.sample_rate as f64;
    let mut scratch = vec![0.0f32; 1024 * ch];
    let core = core.clone();
    let shared_cb = shared.clone();
    let shared_err = shared.clone();

    let stream = device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _| {
            let start = Instant::now();
            match core.try_lock() {
                Ok(mut core) => {
                    for chunk in data.chunks_mut(scratch.len()) {
                        let s = &mut scratch[..chunk.len()];
                        core.process(s);
                        for (o, &x) in chunk.iter_mut().zip(s.iter()) {
                            *o = T::from_sample(x);
                        }
                    }
                }
                // Only happens while a new device is being opened.
                Err(_) => data.fill(T::EQUILIBRIUM),
            }
            let budget = (data.len() / ch) as f64 / sr;
            if budget > 0.0 {
                let load = (start.elapsed().as_secs_f64() / budget) as f32;
                let prev = f32::from_bits(shared_cb.cpu_load.load(Relaxed));
                shared_cb.cpu_load.store((prev * 0.95 + load * 0.05).to_bits(), Relaxed);
            }
        },
        move |err| {
            if err.kind() == cpal::ErrorKind::Xrun {
                shared_err.xruns.fetch_add(1, Relaxed);
                return;
            }
            log::warn!("audio stream error: {err}");
            match err.kind() {
                // The stream is dead: ask the device thread to reopen it.
                cpal::ErrorKind::StreamInvalidated | cpal::ErrorKind::DeviceNotAvailable => {
                    // Full means a reopen is already pending.
                    let _ = broken.try_send(());
                }
                // Rerouted by the system; still playing.
                cpal::ErrorKind::DeviceChanged => {}
                _ => {
                    if let Ok(mut e) = shared_err.error.lock() {
                        *e = Some(err.to_string());
                    }
                }
            }
        },
        None,
    )?;
    Ok(stream)
}
