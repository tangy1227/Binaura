//! Level changes at the ears when a source comes closer than the 3.25 m at which the HRTFs were
//! measured, from the exact solution for a point source near a rigid sphere (Duda & Martens 1998).
//!
//! Checked against the KU100 measured at 0.25-1.5 m: this alone brings the interaural level error at
//! 0.25 m from 6.3 dB to 0.7 dB below 1.5 kHz. Parallax correction made it worse and is not applied.

use realfft::num_complex::Complex;

/// Radius of the sphere that behaves most like the KU100 (fitted on half of the measured azimuths; the
/// other half and a second measurement grid agree). The textbook 8.75 cm underestimates the effect.
const HEAD: f64 = 0.100;
const C: f64 = 343.0;
const REF: f64 = 3.25;
const NEAREST: f32 = 0.15;
const RADII: usize = 14;
const ANGLES: usize = 19;
const FREQS: usize = 12;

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
    /// Linear gain, `[radius][angle][frequency]`.
    table: Vec<f32>,
    /// For each output bin: position on the table's frequency axis.
    pos: Vec<(usize, f32)>,
}

impl NearField {
    pub fn new(fs: f32, bins: usize) -> Self {
        let freq = |i: usize| 100.0 * 160f64.powf(i as f64 / (FREQS - 1) as f64);
        let mut table = Vec::with_capacity(RADII * ANGLES * FREQS);
        for r in 0..RADII {
            let r = NEAREST as f64 * (REF / NEAREST as f64).powf(r as f64 / (RADII - 1) as f64);
            for a in 0..ANGLES {
                let a = std::f64::consts::PI * a as f64 / (ANGLES - 1) as f64;
                table.extend((0..FREQS).map(|f| (sphere(r, a, freq(f)) / sphere(REF, a, freq(f))) as f32));
            }
        }
        let pos = (0..bins)
            .map(|k| {
                let f = (k as f64 * fs as f64 / (2 * (bins - 1)) as f64).max(100.0);
                let x = ((f / 100.0).ln() / 160f64.ln() * (FREQS - 1) as f64).min((FREQS - 1) as f64 - 1e-6);
                (x as usize, x.fract() as f32)
            })
            .collect();
        Self { table, pos }
    }

    /// Gain per bin for the ear on side `side` (+1 left, -1 right), multiplied into `shape`.
    pub fn apply(&self, r: f32, dir: [f32; 3], side: f32, shape: &mut [f32]) {
        if r >= REF as f32 {
            return;
        }
        let x = ((r.max(NEAREST) / NEAREST).ln() / (REF as f32 / NEAREST).ln() * (RADII - 1) as f32).min(RADII as f32 - 1.001);
        let y = ((dir[1] * side).clamp(-1.0, 1.0).acos() / std::f32::consts::PI * (ANGLES - 1) as f32).min(ANGLES as f32 - 1.001);
        let (i, j, tx, ty) = (x as usize, y as usize, x.fract(), y.fract());
        let row = |i: usize, j: usize| &self.table[(i * ANGLES + j) * FREQS..][..FREQS];
        let g: [f32; FREQS] = std::array::from_fn(|f| {
            (row(i, j)[f] * (1.0 - ty) + row(i, j + 1)[f] * ty) * (1.0 - tx)
                + (row(i + 1, j)[f] * (1.0 - ty) + row(i + 1, j + 1)[f] * ty) * tx
        });
        for (s, &(f, t)) in shape.iter_mut().zip(&self.pos) {
            *s *= g[f] * (1.0 - t) + g[f + 1] * t;
        }
    }

    /// Growth of the interaural delay at close range, fitted to the KU100 near-field measurements
    /// (+11 % at 0.25 m, +3 % at 1 m).
    pub fn itd_scale(r: f32) -> f32 {
        1.0 + 0.045 * (r.max(NEAREST).powf(-0.8) - (REF as f32).powf(-0.8)).max(0.0)
    }
}
