//! What changes at the ears when a source comes closer than the 3.25 m at which the HRTFs were measured,
//! from the exact solution for a point source near a rigid sphere (Duda & Martens 1998).
//!
//! The change is a minimum-phase filter and extra travel time: together they give the exact phase to within
//! 4 us. The phase must not be left out. A bare level change starts before the sound arrives, does not fit
//! in front of it in the FFT and is then heard as distortion.
//!
//! Checked against the KU100 measured at 0.25-1.5 m: this alone brings the interaural level error at
//! 0.25 m from 6.3 dB to 0.7 dB below 1.5 kHz. Parallax correction made it worse and is not applied.

use realfft::num_complex::{Complex, Complex32};
use realfft::RealFftPlanner;

use crate::hrtf::{smoothstep, Fitter, MinPhase, ASSET_FS, BINS};

/// Radius of the sphere that behaves most like the KU100 (fitted on half of the measured azimuths; the
/// other half and a second measurement grid agree). The textbook 8.75 cm underestimates the effect.
const HEAD: f64 = 0.100;
const C: f64 = 343.0;
const REF: f64 = 3.25;
const NEAREST: f32 = 0.15;
const RADII: usize = 14;
const ANGLES: usize = 19;
const FREQS: usize = 12;
/// Length of a filter at 48 kHz, and of the part in which it fades out. It has to fit behind the ear's own
/// response.
const TAPS: usize = 96;
const FADE: f32 = 48.0;

/// Pressure on the sphere at `angle` from the source, relative to the free field at its centre.
fn sphere(r: f64, angle: f64, f: f64) -> f64 {
    let (mu, rho, x) = (2.0 * std::f64::consts::PI * f * HEAD / C, r / HEAD, angle.cos());
    let i = Complex::new(0.0, 1.0);
    let (zr, za) = (1.0 / (i * mu * rho), 1.0 / (i * mu));
    let (mut qr2, mut qr1, mut qa2, mut qa1) = (zr, zr * (1.0 - zr), za, za * (1.0 - za));
    let (mut p2, mut p1) = (1.0, x);
    let mut sum = zr / (za * (za - 1.0)) + 3.0 * x * zr * (zr - 1.0) / (za * (2.0 * za * za - 2.0 * za + 1.0));
    for m in 2..80 {
        let k = m as f64;
        let (qr, qa) = (-(2.0 * k - 1.0) * zr * qr1 + qr2, -(2.0 * k - 1.0) * za * qa1 + qa2);
        let p = ((2.0 * k - 1.0) * x * p1 - (k - 1.0) * p2) / k;
        let term = (2.0 * k + 1.0) * p * qr / ((k + 1.0) * za * qa - qa1);
        sum += term;
        if k > 1.3 * mu + 10.0 && term.norm() < 1e-8 * sum.norm() {
            break;
        }
        (qr2, qr1, qa2, qa1, p2, p1) = (qr1, qr, qa1, qa, p1, p);
    }
    (sum * rho / mu).norm()
}

pub struct NearField {
    /// Minimum-phase filters on the host's frequency grid, `[radius][angle][bin]`.
    filters: Vec<Complex32>,
    bins: usize,
}

impl NearField {
    pub fn new(fs: f32, bins: usize) -> Self {
        let freq = |i: usize| 100.0 * 160f64.powf(i as f64 / (FREQS - 1) as f64);
        let mut planner = RealFftPlanner::new();
        let (mut phase, mut fitter) = (MinPhase::new(&mut planner), Fitter::new(&mut planner));
        let window: Vec<f32> = (0..TAPS).map(|t| smoothstep((TAPS - t) as f32 / FADE)).collect();
        let step = fs / (2 * (bins - 1)) as f32;
        let (mut change, mut angle) = ([0.0f32; BINS], [0.0f32; BINS]);
        let mut spec = [Complex32::default(); BINS];
        let mut filters = vec![Complex32::default(); RADII * ANGLES * bins];
        for (i, out) in filters.chunks_exact_mut(bins).enumerate() {
            let r = NEAREST as f64 * (REF / NEAREST as f64).powf((i / ANGLES) as f64 / (RADII - 1) as f64);
            let a = std::f64::consts::PI * (i % ANGLES) as f64 / (ANGLES - 1) as f64;
            let gain: [f32; FREQS] = std::array::from_fn(|f| (sphere(r, a, freq(f)) / sphere(REF, a, freq(f))).ln() as f32);
            for (k, c) in change.iter_mut().enumerate() {
                let hz = (k as f32 * ASSET_FS / (2 * (BINS - 1)) as f32).max(100.0);
                let x = ((hz / 100.0).ln() / 160f32.ln() * (FREQS - 1) as f32).min(FREQS as f32 - 1.001);
                *c = gain[x as usize] * (1.0 - x.fract()) + gain[x as usize + 1] * x.fract();
            }
            phase.compute(&change, &mut angle);
            for ((s, c), a) in spec.iter_mut().zip(&change).zip(&angle) {
                *s = Complex32::from_polar(c.exp(), *a);
            }
            fitter.run(&mut spec, &window, step, out);
        }
        Self { filters, bins }
    }

    /// Multiply `shape` by the filter for the ear on side `side` (+1 left, -1 right). Allocation-free.
    pub fn apply(&self, r: f32, dir: [f32; 3], side: f32, shape: &mut [Complex32]) {
        if r >= REF as f32 {
            return;
        }
        let x = ((r.max(NEAREST) / NEAREST).ln() / (REF as f32 / NEAREST).ln() * (RADII - 1) as f32).min(RADII as f32 - 1.001);
        let y = ((dir[1] * side).clamp(-1.0, 1.0).acos() / std::f32::consts::PI * (ANGLES - 1) as f32).min(ANGLES as f32 - 1.001);
        let (i, j, tx, ty) = (x as usize, y as usize, x.fract(), y.fract());
        let at = |i: usize, j: usize| &self.filters[(i * ANGLES + j) * self.bins..][..self.bins];
        let (a, b, c, d) = (at(i, j), at(i, j + 1), at(i + 1, j), at(i + 1, j + 1));
        for (k, s) in shape.iter_mut().enumerate() {
            *s *= (a[k] * (1.0 - ty) + b[k] * ty) * (1.0 - tx) + (c[k] * (1.0 - ty) + d[k] * ty) * tx;
        }
    }

    /// Growth of the interaural delay at close range, fitted to the KU100 near-field measurements
    /// (+11 % at 0.25 m, +3 % at 1 m).
    pub fn itd_scale(r: f32) -> f32 {
        1.0 + 0.045 * (r.max(NEAREST).powf(-0.8) - (REF as f32).powf(-0.8)).max(0.0)
    }
}
