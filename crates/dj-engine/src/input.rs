//! Recording from the default input (a microphone or line in), for the
//! sampler.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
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
