//! Keeps the output below full scale.
//!
//! The peaks of finished music are trimmed to full scale, and any filter, even one that changes no level,
//! brings some of them back. The limiter sees them coming, including those between two samples, and turns both
//! ears down together so that the direction stays where it is. Below the ceiling it only delays.

use std::collections::VecDeque;

use crate::delay::DelayLine;

/// Highest level of the output: -1 dBTP, the limit in EBU R 128.
const CEILING: f32 = 0.891;
/// Time in which the gain glides down before a peak, in seconds.
const GLIDE: f32 = 0.0015;
/// Time for which it then rests. It spans half a period of 42 Hz: a gain that followed the single swings of a
/// bass note would distort it.
const REST: f32 = 0.012;
/// Recovery after a short peak, in seconds.
const RECOVER: f32 = 0.15;
/// A slower gain follows the first one, and the lower of the two counts. Loud passages are then turned down
/// steadily instead of peak by peak. Its time constants (s) on the way down and up.
const STEADY: (f32, f32) = (0.1, 1.5);
/// Length of the filters that look between two samples. They are exact to 0.3 dB up to 21 kHz at 48 kHz.
const TAPS: usize = 16;

/// Filter that reads the signal `mu` of the way between the two middle samples of a window.
fn between(mu: f64) -> [f32; TAPS] {
    let kernel: [f64; TAPS] = std::array::from_fn(|j| {
        let x = std::f64::consts::PI * (j as f64 - (TAPS / 2 - 1) as f64 - mu);
        x.sin() / x * (x / (TAPS as f64 + 0.6)).cos()
    });
    let sum: f64 = kernel.iter().sum();
    kernel.map(|k| (k / sum) as f32)
}

pub struct Limiter {
    lines: [DelayLine; 2],
    /// One filter each for 1/4, 1/2 and 3/4 of the way between two samples.
    between: [[f32; TAPS]; 3],
    /// Samples between input and output.
    delay: usize,
    /// Samples for which a peak keeps the gain down.
    span: u32,
    now: u32,
    /// Peaks that still count, as (time, gain they need): both rise from front to back.
    peaks: VecDeque<(u32, f32)>,
    /// Coefficients per sample for [`RECOVER`] and [`STEADY`].
    recover: f64,
    steady: (f64, f64),
    quick: f64,
    slow: f64,
    /// The last [`GLIDE`] of the gain, whose mean is applied.
    glide: Vec<f64>,
    at: usize,
    sum: f64,
}

impl Limiter {
    pub fn new(fs: f32) -> Self {
        let (glide, delay) = (Self::glide_len(fs), Self::latency_at(fs));
        let span = glide + 1 + (REST * fs) as usize;
        let per_sample = |seconds: f32| 1.0 - (-1.0 / (seconds * fs) as f64).exp();
        Self {
            lines: std::array::from_fn(|_| DelayLine::new(delay + TAPS)),
            between: [0.25, 0.5, 0.75].map(between),
            delay,
            span: span as u32,
            now: 0,
            peaks: VecDeque::with_capacity(span + 1),
            recover: per_sample(RECOVER),
            steady: (per_sample(STEADY.0), per_sample(STEADY.1)),
            quick: 1.0,
            slow: 1.0,
            glide: vec![1.0; glide],
            at: 0,
            sum: glide as f64,
        }
    }

    /// Samples by which the output is late, whether the limiter is on or not.
    pub fn latency(&self) -> usize {
        self.delay
    }

    /// [`Limiter::latency`] at any sample rate. Nothing else changes it.
    pub fn latency_at(fs: f32) -> usize {
        Self::glide_len(fs) - 1 + TAPS / 2
    }

    fn glide_len(fs: f32) -> usize {
        (GLIDE * fs).ceil().max(1.0) as usize
    }

    /// Forget all audio.
    pub fn reset(&mut self) {
        self.lines.iter_mut().for_each(DelayLine::clear);
        self.peaks.clear();
        (self.quick, self.slow, self.sum) = (1.0, 1.0, self.glide.len() as f64);
        self.glide.fill(1.0);
    }

    /// Limit any number of samples in place and return the lowest gain on the way. When it is not `on`, the
    /// gain returns to 1 and stays there. Never allocates.
    pub fn process(&mut self, on: bool, left: &mut [f32], right: &mut [f32]) -> f32 {
        let mut lowest = 1.0f32;
        for (l, r) in left.iter_mut().zip(right) {
            let mut peak = 0.0f32;
            for (line, x) in self.lines.iter_mut().zip([*l, *r]) {
                line.write(&[if x.is_finite() { x } else { 0.0 }]);
                let w = line.window(0, TAPS);
                peak = peak.max(w[TAPS / 2 - 1].abs());
                for k in &self.between {
                    peak = peak.max(k.iter().zip(w).map(|(k, x)| k * x).sum::<f32>().abs());
                }
            }
            let need = if on && peak > CEILING { CEILING / peak } else { 1.0 };

            // The lowest gain that any peak within `span` needs.
            self.now = self.now.wrapping_add(1);
            while self.peaks.back().is_some_and(|p| p.1 >= need) {
                self.peaks.pop_back();
            }
            self.peaks.push_back((self.now, need));
            if self.now.wrapping_sub(self.peaks[0].0) >= self.span {
                self.peaks.pop_front();
            }
            let need = self.peaks[0].1 as f64;

            self.quick = need.min(self.quick + self.recover * (need - self.quick));
            let k = if self.quick < self.slow { self.steady.0 } else { self.steady.1 };
            self.slow += k * (self.quick - self.slow);

            let gain = self.quick.min(self.slow);
            self.sum += gain - self.glide[self.at];
            self.glide[self.at] = gain;
            self.at = (self.at + 1) % self.glide.len();
            let gain = (self.sum / self.glide.len() as f64).min(1.0) as f32;
            lowest = lowest.min(gain);
            *l = self.lines[0].window(self.delay, 1)[0] * gain;
            *r = self.lines[1].window(self.delay, 1)[0] * gain;
        }
        lowest
    }
}
