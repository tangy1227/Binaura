//! Delay line with band-limited fractional reads.

const TAPS: usize = 8;
const PHASES: usize = 256;

/// Shortest delay the interpolator can read, in samples.
pub const MIN_DELAY: f32 = 4.0;

/// Windowed-sinc kernels for fractional delays, shared by all readers.
pub struct Sinc(Vec<[f32; TAPS]>);

impl Sinc {
    pub fn new() -> Self {
        let kernel = |p: usize| {
            let mu = p as f64 / PHASES as f64;
            let mut k: [f64; TAPS] = std::array::from_fn(|j| {
                let x = j as f64 - 3.0 - mu;
                let w = (std::f64::consts::PI * x / (TAPS as f64 + 0.6)).cos().powi(2);
                let s = std::f64::consts::PI * x;
                if x.abs() < 1e-9 { 1.0 } else { s.sin() / s * w }
            });
            let sum: f64 = k.iter().sum();
            k.iter_mut().for_each(|v| *v /= sum);
            k.map(|v| v as f32)
        };
        Self((0..=PHASES).map(kernel).collect())
    }

    #[inline]
    fn at(&self, mu: f32) -> [f32; TAPS] {
        let x = mu * PHASES as f32;
        let (i, t) = ((x as usize).min(PHASES - 1), x.fract());
        std::array::from_fn(|j| self.0[i][j] * (1.0 - t) + self.0[i + 1][j] * t)
    }
}

/// Every sample is stored twice, half a buffer apart, so any window is contiguous.
pub struct DelayLine {
    buf: Vec<f32>,
    len: usize,
    /// Index one past the newest sample, in `0..len`.
    head: usize,
}

impl DelayLine {
    pub fn new(min_len: usize) -> Self {
        let len = min_len.next_power_of_two();
        Self { buf: vec![0.0; 2 * len], len, head: 0 }
    }

    pub fn clear(&mut self) {
        self.buf.fill(0.0);
    }

    pub fn max_delay(&self, hop: usize) -> f32 {
        (self.len - hop - TAPS) as f32
    }

    pub fn write(&mut self, x: &[f32]) {
        for &v in x {
            self.buf[self.head] = v;
            self.buf[self.head + self.len] = v;
            self.head = (self.head + 1) & (self.len - 1);
        }
    }

    /// `n` consecutive samples, the last of which is `delay` samples older than the newest.
    #[inline]
    pub fn window(&self, delay: usize, n: usize) -> &[f32] {
        let end = self.head + self.len - delay;
        &self.buf[end - n..end]
    }

    /// Fill `out` with the block just written, delayed by `delay` at its start and changing by `step`
    /// per sample.
    pub fn read(&self, sinc: &Sinc, delay: f32, step: f32, out: &mut [f32]) {
        let n = out.len();
        if step == 0.0 {
            let (d, k) = (delay as usize, sinc.at(delay.fract()));
            // out[i] = sum_j k[j] * x[i - d - (j - 3)]
            let src = self.window(d - 3, n + TAPS - 1);
            for (i, o) in out.iter_mut().enumerate() {
                let w = &src[i..i + TAPS];
                *o = (0..TAPS).map(|j| k[j] * w[TAPS - 1 - j]).sum();
            }
        } else {
            for (i, o) in out.iter_mut().enumerate() {
                let t = delay + step * (i + 1) as f32;
                let (d, k) = (t as usize, sinc.at(t.fract()));
                let w = self.window(d + n - 1 - i - 3, TAPS);
                *o = (0..TAPS).map(|j| k[j] * w[TAPS - 1 - j]).sum();
            }
        }
    }
}
