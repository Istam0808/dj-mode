//! Sample rate conversion for the encoders that take only some rates:
//! band-limited (a Kaiser-windowed sinc), any ratio, a piece at a time.
//! Interleaved stereo. Output sample `k` sits exactly at input time
//! `k * from / to`: no delay to make up for.

/// Zero crossings of the sinc either side: sets how steep the cut is.
const ZEROS: f64 = 48.0;
/// Kaiser window shape: about 90 dB down past the cut.
const BETA: f64 = 9.0;
/// The cut, as a share of the lower rate: just under its Nyquist, so
/// nothing folds back, and flat to about 20 kHz at 44.1 / 48 kHz.
const CUTOFF: f64 = 0.46;
/// Phase tables up to this many phases; past it, weights are worked out as
/// they are needed (odd rate pairs only).
const MAX_TABLE_PHASES: u64 = 4096;

/// The rate the common encoders want for audio at `rate`: 44.1 kHz for its
/// family (22.05, 88.2, 176.4…), 48 kHz for the rest.
pub fn common_rate(rate: u32) -> u32 {
    if rate.is_multiple_of(11025) {
        44100
    } else {
        48000
    }
}

pub struct Resampler {
    from: u32,
    to: u32,
    /// `to / from` as a fraction in lowest terms: output frame `k` is at
    /// input frame `k * m / l`, phase `(k * m) % l` of `l`.
    l: u64,
    m: u64,
    /// Inputs either side of an output: `2 * half` weights each.
    half: usize,
    shape: Shape,
    /// `l` rows of weights (None: worked out per output).
    table: Option<Vec<f32>>,
    row: Vec<f32>,
    /// Input from frame `base` on (silence before the start).
    buf: Vec<f32>,
    base: i64,
    /// Next output frame, and input frames given.
    next: u64,
    taken: u64,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Resampler {
        assert!(from > 0 && to > 0, "sample rates must be above 0");
        let g = gcd(from as u64, to as u64);
        let (l, m) = (to as u64 / g, from as u64 / g);
        let fc = CUTOFF * from.min(to) as f64 / from as f64;
        let reach = ZEROS / (2.0 * fc);
        let half = reach.ceil() as usize;
        let mut r = Resampler {
            from,
            to,
            l,
            m,
            half,
            shape: Shape { l, half, fc, reach },
            table: None,
            row: vec![0.0; 2 * half],
            buf: vec![0.0; 2 * half],
            base: -(half as i64),
            next: 0,
            taken: 0,
        };
        if l <= MAX_TABLE_PHASES {
            let mut table = Vec::with_capacity(l as usize * 2 * half);
            for p in 0..l {
                r.shape.weights(p, &mut r.row);
                table.extend_from_slice(&r.row);
            }
            r.table = Some(table);
        }
        r
    }

    pub fn from_rate(&self) -> u32 {
        self.from
    }

    pub fn to_rate(&self) -> u32 {
        self.to
    }


    /// Interleaved stereo in, at the new rate out (appended to `out`).
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        self.buf.extend_from_slice(&input[..input.len() / 2 * 2]);
        self.taken += input.len() as u64 / 2;
        self.run(u64::MAX, out);
    }

    /// The end: what the last input still makes (as if silence followed).
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        self.buf.resize(self.buf.len() + 2 * self.half, 0.0);
        let total = (self.taken * self.l).div_ceil(self.m);
        self.run(total, out);
    }

    /// Outputs, while their inputs are all here (and before `until`).
    fn run(&mut self, until: u64, out: &mut Vec<f32>) {
        let have = self.base + (self.buf.len() / 2) as i64;
        let n = 2 * self.half;
        while self.next < until {
            let pos = self.next * self.m;
            let (i, p) = ((pos / self.l) as i64, pos % self.l);
            if i + self.half as i64 >= have {
                break;
            }
            let start = 2 * (i + 1 - self.half as i64 - self.base) as usize;
            let x = &self.buf[start..start + 2 * n];
            let row: &[f32] = match &self.table {
                Some(t) => &t[p as usize * n..(p as usize + 1) * n],
                None => {
                    self.shape.weights(p, &mut self.row);
                    &self.row
                }
            };
            let (mut a, mut b) = (0f32, 0f32);
            for (w, f) in row.iter().zip(x.chunks_exact(2)) {
                a += w * f[0];
                b += w * f[1];
            }
            out.push(a);
            out.push(b);
            self.next += 1;
        }
        // Keep what the next output still needs.
        let first = ((self.next * self.m / self.l) as i64 + 1 - self.half as i64).max(self.base);
        let drop = (first - self.base) as usize;
        if drop >= 4096 || drop * 2 >= self.buf.len() / 2 {
            self.buf.drain(..2 * drop);
            self.base = first;
        }
    }
}

/// The kernel: a sinc cut at `fc` cycles per input sample, windowed to
/// `reach` input frames either side.
struct Shape {
    l: u64,
    half: usize,
    fc: f64,
    reach: f64,
}

impl Shape {
    /// Weights for phase `p` into `row`, for inputs `i - half + 1 ..= i +
    /// half` around input frame `i + p / l`; they add up to 1.
    fn weights(&self, p: u64, row: &mut [f32]) {
        let frac = p as f64 / self.l as f64;
        let i0 = bessel_i0(BETA);
        let w = std::f64::consts::TAU * self.fc;
        let mut sum = 0.0;
        for (j, r) in row.iter_mut().enumerate() {
            let d = frac + self.half as f64 - 1.0 - j as f64;
            let x = d / self.reach;
            let v = if x.abs() >= 1.0 {
                0.0
            } else {
                let sinc = if d == 0.0 { 1.0 } else { (w * d).sin() / (w * d) };
                sinc * bessel_i0(BETA * (1.0 - x * x).sqrt()) / i0
            };
            *r = v as f32;
            sum += v;
        }
        if sum.abs() > 1e-12 {
            row.iter_mut().for_each(|r| *r = (*r as f64 / sum) as f32);
        }
    }
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// Modified Bessel function of the first kind, order 0 (for the window).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)) * (x / (2.0 * k));
        sum += term;
        k += 1.0;
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Stereo: a tone at `hz` on the left, half as loud on the right.
    fn tone(hz: f64, rate: u32, secs: f64, amp: f32) -> Vec<f32> {
        (0..(secs * rate as f64) as usize)
            .flat_map(|i| {
                let x = amp * (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin() as f32;
                [x, 0.5 * x]
            })
            .collect()
    }

    fn run(from: u32, to: u32, input: &[f32], piece: usize) -> Vec<f32> {
        let mut r = Resampler::new(from, to);
        let mut out = Vec::new();
        for c in input.chunks(2 * piece) {
            r.process(c, &mut out);
        }
        r.flush(&mut out);
        out
    }

    fn rms(x: &[f32]) -> f64 {
        (x.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / x.len() as f64).sqrt()
    }

    #[test]
    fn rates_come_out_right_at_any_ratio() {
        for (from, to) in [(96000, 48000), (88200, 44100), (192000, 48000), (44100, 48000), (48000, 44100), (64000, 48000), (22050, 44100), (50000, 48000), (37800, 48000)] {
            let input = tone(1000.0, from, 2.0, 0.5);
            let out = run(from, to, &input, 1111);
            // As long as the input, to the frame.
            assert_eq!(out.len() / 2, (2 * from as usize * to as usize).div_ceil(from as usize), "{from} → {to}");
            // The tone, as loud as it was, on both sides, at the new rate:
            // each output frame is the input at its own time.
            let ideal = |k: usize, gain: f64| gain * 0.5 * (std::f64::consts::TAU * 1000.0 * k as f64 / to as f64).sin();
            let skip = to as usize / 10;
            let worst = (skip..out.len() / 2 - skip)
                .map(|k| ((out[2 * k] as f64 - ideal(k, 1.0)).abs()).max((out[2 * k + 1] as f64 - ideal(k, 0.5)).abs()))
                .fold(0.0, f64::max);
            assert!(worst < 1e-3, "{from} → {to}: off by {worst}");
        }
    }

    #[test]
    fn what_the_new_rate_cannot_hold_is_gone() {
        // 30 kHz at 96 kHz would fold back to 18 kHz at 48 kHz.
        for (from, to, hz) in [(96000, 48000, 30000.0), (192000, 48000, 40000.0), (88200, 44100, 25000.0), (64000, 48000, 26000.0)] {
            let out = run(from, to, &tone(hz, from, 1.0, 0.5), 4096);
            let r = rms(&out[to as usize / 5..out.len() - to as usize / 5]);
            assert!(r < 0.5 * 10f64.powf(-80.0 / 20.0), "{hz} Hz at {from} → {to}: rms {r}, should be 80 dB down");
        }
        // 19 kHz passes.
        let out = run(96000, 48000, &tone(19000.0, 96000, 1.0, 0.5), 4096);
        let r = rms(&out.iter().step_by(2).copied().collect::<Vec<_>>()[9600..38400]);
        assert!((r - 0.5 / 2f64.sqrt()).abs() < 0.005, "19 kHz: rms {r}");
    }

    #[test]
    fn pieces_of_any_size_give_the_same_output() {
        let input = tone(440.0, 44100, 1.0, 0.7);
        let whole = run(44100, 48000, &input, input.len());
        for piece in [1, 3, 100, 4096, 30000] {
            assert_eq!(run(44100, 48000, &input, piece), whole, "pieces of {piece}");
        }
        // Odd pairs work out their weights as they go, to the same effect.
        let mut odd = Resampler::new(48000, 47999);
        assert!(odd.table.is_none());
        let mut out = Vec::new();
        odd.process(&tone(1000.0, 48000, 0.5, 0.5), &mut out);
        odd.flush(&mut out);
        assert_eq!(out.len() / 2, 24000);
        assert!((rms(&out.iter().step_by(2).copied().collect::<Vec<_>>()[4800..19200]) - 0.5 / 2f64.sqrt()).abs() < 0.005);
    }
}
