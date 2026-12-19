//! Safe wrapper around Signalsmith Stretch (vendored C++, see `vendor/`):
//! changes tempo without changing pitch, and pitch without changing tempo.

use std::ffi::c_void;
use std::ptr::NonNull;

extern "C" {
    fn djs_create(channels: i32, sample_rate: f32) -> *mut c_void;
    fn djs_destroy(h: *mut c_void);
    fn djs_reset(h: *mut c_void);
    fn djs_input_latency(h: *mut c_void) -> i32;
    fn djs_output_latency(h: *mut c_void) -> i32;
    fn djs_block_samples(h: *mut c_void) -> i32;
    fn djs_interval_samples(h: *mut c_void) -> i32;
    fn djs_set_transpose(h: *mut c_void, factor: f32);
    fn djs_seek(h: *mut c_void, input: *const f32, frames: i32, rate: f64);
    fn djs_process(h: *mut c_void, input: *const f32, in_frames: i32, out: *mut f32, out_frames: i32);
}

/// Stereo time-stretcher. Creating and dropping allocate; everything else is
/// safe to call on the audio thread.
pub struct Stretcher {
    raw: NonNull<c_void>,
}

// The C++ object is only touched through `&mut self`.
unsafe impl Send for Stretcher {}

const CHANNELS: usize = 2;

impl Stretcher {
    pub fn new(sample_rate: f64) -> Self {
        // SAFETY: plain constructor; returns a heap object we own.
        let raw = unsafe { djs_create(CHANNELS as i32, sample_rate as f32) };
        Stretcher { raw: NonNull::new(raw).expect("signalsmith-stretch allocation failed") }
    }

    /// Input frames the stretcher reads ahead of the point it is processing.
    pub fn input_latency(&self) -> usize {
        unsafe { djs_input_latency(self.raw.as_ptr()) as usize }
    }

    /// Output frames between processing a point and hearing it.
    pub fn output_latency(&self) -> usize {
        unsafe { djs_output_latency(self.raw.as_ptr()) as usize }
    }

    /// Input needed by [`Stretcher::seek`] to fully prime the analysis.
    pub fn preroll(&self) -> usize {
        unsafe { (djs_block_samples(self.raw.as_ptr()) + djs_interval_samples(self.raw.as_ptr())) as usize }
    }

    pub fn reset(&mut self) {
        unsafe { djs_reset(self.raw.as_ptr()) }
    }

    /// Pitch multiplier (1 = unchanged, 2 = an octave up).
    pub fn set_transpose(&mut self, factor: f32) {
        unsafe { djs_set_transpose(self.raw.as_ptr(), factor) }
    }

    /// Prime with interleaved input leading up to the new play point.
    pub fn seek(&mut self, input: &[f32], rate: f64) {
        let frames = input.len() / CHANNELS;
        unsafe { djs_seek(self.raw.as_ptr(), input.as_ptr(), frames as i32, rate) }
    }

    /// Stretch `input` to exactly fill `output` (both interleaved stereo).
    pub fn process(&mut self, input: &[f32], output: &mut [f32]) {
        let inf = input.len() / CHANNELS;
        let outf = output.len() / CHANNELS;
        unsafe { djs_process(self.raw.as_ptr(), input.as_ptr(), inf as i32, output.as_mut_ptr(), outf as i32) }
    }
}

/// `input` (interleaved stereo) moved by `semitones`, same length and in
/// the same place: for a sample put into another key, away from the audio
/// thread.
pub fn transpose(input: &[f32], sample_rate: u32, semitones: f64) -> Vec<f32> {
    let frames = input.len() / CHANNELS;
    if semitones.abs() < 1e-3 || frames == 0 {
        return input.to_vec();
    }
    let mut s = Stretcher::new(sample_rate as f64);
    s.set_transpose(2f64.powf(semitones / 12.0) as f32);
    // What goes in comes out this much later: run past the end, then drop it.
    let late = s.input_latency() + s.output_latency();
    let mut padded = input.to_vec();
    padded.resize((frames + late) * CHANNELS, 0.0);
    let mut out = vec![0.0; padded.len()];
    const BLOCK: usize = 1024 * CHANNELS;
    for (i, o) in padded.chunks(BLOCK).zip(out.chunks_mut(BLOCK)) {
        s.process(i, o);
    }
    out.drain(..late * CHANNELS);
    out.truncate(frames * CHANNELS);
    out
}

impl Drop for Stretcher {
    fn drop(&mut self) {
        unsafe { djs_destroy(self.raw.as_ptr()) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frequency of a stereo signal's left channel by zero crossings.
    pub(crate) fn frequency(buf: &[f32], sr: f64) -> f64 {
        let left: Vec<f32> = buf.chunks_exact(2).map(|f| f[0]).collect();
        let crossings = left.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        crossings as f64 / (left.len() as f64 / sr)
    }

    fn sine(freq: f64, frames: usize, sr: f64) -> Vec<f32> {
        (0..frames)
            .flat_map(|i| {
                let s = (std::f64::consts::TAU * freq * i as f64 / sr).sin() as f32 * 0.5;
                [s, s]
            })
            .collect()
    }

    #[test]
    fn stretches_without_changing_pitch() {
        let sr = 48000.0;
        let mut st = Stretcher::new(sr);
        let input = sine(440.0, 96000, sr);
        // Play 2 s of input in 1.6 s: 25 % faster.
        let mut out = vec![0.0f32; 76800 * 2];
        st.process(&input, &mut out);
        let tail = &out[out.len() / 2..];
        let f = frequency(tail, sr);
        assert!((f - 440.0).abs() < 5.0, "{f} Hz");
    }

    #[test]
    fn transposes_without_changing_length() {
        let sr = 48000.0;
        let mut st = Stretcher::new(sr);
        st.set_transpose(2.0f32.powf(7.0 / 12.0)); // a fifth up
        let input = sine(440.0, 96000, sr);
        let mut out = vec![0.0f32; input.len()];
        st.process(&input, &mut out);
        let f = frequency(&out[out.len() / 2..], sr);
        assert!((f - 659.3).abs() < 6.0, "{f} Hz");
    }

    #[test]
    fn transpose_moves_the_pitch_not_the_time() {
        let sr = 44100.0;
        // Silence, then A4 from 0.5 s to 1.5 s, then silence.
        let input: Vec<f32> = (0..(2.0 * sr) as usize)
            .flat_map(|i| {
                let t = i as f64 / sr;
                let v = if (0.5..1.5).contains(&t) { (t * 440.0 * std::f64::consts::TAU).sin() as f32 * 0.5 } else { 0.0 };
                [v, v]
            })
            .collect();
        let out = transpose(&input, sr as u32, 12.0);
        assert_eq!(out.len(), input.len());
        // An octave up, and still where it was: quiet before and after.
        let at = |a: f64, b: f64| &out[(a * sr) as usize * 2..(b * sr) as usize * 2];
        let f = frequency(at(0.7, 1.3), sr);
        assert!((f - 880.0).abs() < 8.0, "{f} Hz");
        let level = |a: f64, b: f64| at(a, b).iter().fold(0f32, |m, v| m.max(v.abs()));
        assert!(level(0.0, 0.4) < 0.02, "{}", level(0.0, 0.4));
        assert!(level(0.6, 1.4) > 0.3);
        assert!(level(1.6, 2.0) < 0.02, "{}", level(1.6, 2.0));
        assert_eq!(transpose(&input, sr as u32, 0.0), input);
    }
}
