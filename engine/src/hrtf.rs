//! HRTF set: built once per sample rate / option change (off the audio thread), then queried per path.
//!
//! The embedded asset (`tools/build_hrtf_asset.py`) holds delay-aligned KU100 responses and a
//! "consensus" magnitude averaged over 93 people. Building a set combines them:
//! the KU100 contributes phase and timing, the consensus contributes the spectral shape.

use std::f32::consts::PI;

use realfft::num_complex::Complex32;
use realfft::RealFftPlanner;

static ASSET: &[u8] = include_bytes!("../assets/hrtf.bin");

/// Rate and FFT size at which the asset is processed, independent of the host rate.
pub(crate) const ASSET_FS: f32 = 48_000.0;
const N: usize = 512;
pub(crate) const BINS: usize = N / 2 + 1;
/// FFT size for the minimum-phase computation; larger than `N` to keep cepstral aliasing down.
const NC: usize = 2048;
/// Room left in front of the earliest arrival, in samples at 48 kHz. Fractional delays and level changes
/// ring slightly ahead of the onset; without this headroom that ringing wraps around to the end of the
/// filter and is heard as distortion.
const HEADROOM: usize = 32;
/// Length of a finished, delay-aligned response at 48 kHz, including the headroom. Its end is faded out, so
/// even with the longest interaural delay next to nothing lies beyond three quarters of the FFT (192 samples).
const TAPS: usize = 156;
/// Bins of the largest supported FFT (768 kHz).
const MAX_BINS: usize = 2049;
/// Largest gain that makes up for cancellation between neighbouring grid points.
const MAX_MAKE_UP: f32 = 2.0;
/// One half of the kernel (in bins) that smooths this gain over frequency.
const SMOOTH: [f32; 7] = [1.0, 0.95, 0.80, 0.59, 0.35, 0.15, 0.04];
/// Lateral-angle grid (5 degrees) on which the cone-of-confusion means are kept.
const CONES: usize = 37;

/// Mix mode: least level difference between the ears for a source at the side (dB), reached between these
/// two frequencies. Below them the bass stays in the middle.
const MIX_LEVEL: f32 = 15.0;
const MIX_RAMP: (f32, f32) = (100.0, 1200.0);
/// Mix mode: power of both ears together. 2 is the average of the full set; this much sounds as loud as the
/// full set does for sources in front and at the side.
const MIX_POWER: f32 = 2.24;
/// Mix mode: ratio of the corner frequencies of the two all-pass filters that make the time difference.
/// 3 keeps their phases within 60 degrees of each other, so that left and right hardly cancel in mono.
const MIX_CORNERS: f32 = 3.0;
/// The KU100's interaural delay at low frequencies for a source at the side, in seconds. In between it
/// follows the sine of the lateral angle to within 20 us.
const LOW_ITD: f32 = 924e-6;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HrtfOptions {
    /// 0 = the KU100's own magnitudes, 1 = magnitudes of the consensus ear.
    pub consensus: f32,
    /// Scales the part of the spectrum that tells front from back and up from down. 1 = as measured.
    pub contrast: f32,
    /// Size of the listener's ears relative to the data; larger ears move spectral features down.
    pub ear_size: f32,
}

impl Default for HrtfOptions {
    fn default() -> Self {
        Self { consensus: 1.0, contrast: 1.3, ear_size: 1.0 }
    }
}

struct Asset {
    n_az: usize,
    n_el: usize,
    taps: usize,
    pre: usize,
    el0: f32,
    d_el: f32,
    bands: Vec<f32>,
    /// Seconds, `[dir][ear]`.
    delay: Vec<f32>,
    /// dB, `[dir][band]`, left ear.
    consensus: Vec<f32>,
    /// `[dir][ear][tap]`
    ir: Vec<f32>,
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take<const K: usize>(&mut self) -> [u8; K] {
        let (head, tail) = self.0.split_at(K);
        self.0 = tail;
        head.try_into().unwrap()
    }
    fn u32(&mut self) -> usize {
        u32::from_le_bytes(self.take()) as usize
    }
    fn f32(&mut self) -> f32 {
        f32::from_le_bytes(self.take())
    }
    fn i16(&mut self) -> f32 {
        i16::from_le_bytes(self.take()) as f32
    }
}

impl Asset {
    /// The asset is compiled in, so a malformed one is a build error, not a runtime condition.
    fn embedded() -> Self {
        let mut r = Reader(ASSET);
        assert_eq!(&r.take::<8>(), b"HRTFv1\0\0");
        let (_fs, n_az, n_el, taps, pre, n_bands) = (r.u32(), r.u32(), r.u32(), r.u32(), r.u32(), r.u32());
        let (el0, d_el, scale) = (r.f32(), r.f32(), r.f32());
        let dirs = n_az * n_el;
        let bands = (0..n_bands).map(|_| r.f32()).collect();
        let delay = (0..dirs * 2).map(|_| r.f32()).collect();
        let consensus = (0..dirs * n_bands).map(|_| r.i16() / 256.0).collect();
        let ir = (0..dirs * 2 * taps).map(|_| r.i16() * scale).collect();
        Self { n_az, n_el, taps, pre, el0, d_el, bands, delay, consensus, ir }
    }
}

pub(crate) fn smoothstep(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// 0 below `lo`, 1 above `hi`, smooth in log frequency between them.
fn log_ramp(f: f32, lo: f32, hi: f32) -> f32 {
    smoothstep((f.max(1.0) / lo).ln() / (hi / lo).ln())
}

fn erb_rate(f: f32) -> f32 {
    21.4 * (1.0 + 0.00437 * f).log10()
}

pub struct HrtfSet {
    fs: f32,
    bins: usize,
    n_az: usize,
    n_el: usize,
    el0: f32,
    d_el: f32,
    /// Delay-aligned spectra at the host rate, `[dir][ear][bin]`.
    spectra: Vec<Complex32>,
    /// Seconds, `[dir][ear]`.
    delay: Vec<f32>,
    mix: Mix,
}

/// Filters for mix mode. They hold what tells left from right and leave out the tone of the ear, so one
/// entry per lateral angle is enough.
struct Mix {
    /// Level of each ear, minimum phase, `[cone][ear][bin]`. The power of both ears together is flat.
    spectra: Vec<Complex32>,
    /// Seconds by which these filters alone make the left ear lead at low frequencies.
    lead: Vec<f32>,
    /// Arrival time of a source straight ahead in the full set, in seconds.
    delay: f32,
}

impl HrtfSet {
    /// Build a set for `fft_len`-point filters at `fs`. Takes on the order of 100 ms: never call it
    /// from the audio thread.
    pub fn build(fs: f32, fft_len: usize, opt: &HrtfOptions) -> Self {
        let a = Asset::embedded();
        let dirs = a.n_az * a.n_el;
        let hz = |k: usize| k as f32 * ASSET_FS / N as f32;
        let at = |d: usize, e: usize, k: usize| (d * 2 + e) * BINS + k;
        let mirror = |d: usize| d / a.n_az * a.n_az + (a.n_az - d % a.n_az) % a.n_az;

        let mut planner = RealFftPlanner::<f32>::new();
        let fwd = planner.plan_fft_forward(N);

        // Measured spectra and their levels.
        let mut h = vec![Complex32::default(); dirs * 2 * BINS];
        let mut time = vec![0.0f32; N];
        for (ir, out) in a.ir.chunks_exact(a.taps).zip(h.chunks_exact_mut(BINS)) {
            time[..a.taps].copy_from_slice(ir);
            time[a.taps..].fill(0.0);
            fwd.process(&mut time, out).unwrap();
        }
        let measured: Vec<f32> = h.iter().map(|c| 10.0 * (c.norm_sqr() + 1e-18).log10()).collect();

        // Target level: measured below 500 Hz, blending to the consensus ear by 1.5 kHz.
        let band_pos: Vec<(usize, f32)> = (0..BINS)
            .map(|k| {
                let e = erb_rate(hz(k));
                let hi = a.bands.partition_point(|&b| erb_rate(b) < e).clamp(1, a.bands.len() - 1);
                let (e0, e1) = (erb_rate(a.bands[hi - 1]), erb_rate(a.bands[hi]));
                (hi - 1, ((e - e0) / (e1 - e0)).clamp(0.0, 1.0))
            })
            .collect();
        let mut level = measured.clone();
        for d in 0..dirs {
            for e in 0..2 {
                let row = if e == 0 { d } else { mirror(d) } * a.bands.len();
                for k in 0..BINS {
                    let w = opt.consensus * log_ramp(hz(k), 500.0, 1500.0);
                    let (b, t) = band_pos[k];
                    let c = a.consensus[row + b] * (1.0 - t) + a.consensus[row + b + 1] * t;
                    level[at(d, e, k)] += w * (c - level[at(d, e, k)]);
                }
            }
        }

        // Split each spectrum into the mean over its cone of confusion (left/right information) and the
        // remainder (front/back and height), then scale the remainder.
        let elevation = |d: usize| (a.el0 + a.d_el * (d / a.n_az) as f32).to_radians();
        let area: Vec<f32> = (0..dirs).map(|d| elevation(d).cos()).collect();
        let total: f32 = area.iter().sum();
        let lateral: Vec<f32> = (0..dirs)
            .map(|d| {
                let az = (d % a.n_az) as f32 * 2.0 * PI / a.n_az as f32;
                (az.sin() * elevation(d).cos()).asin().to_degrees()
            })
            .collect();
        let mut cone = vec![0.0f32; CONES * 2 * BINS];
        for (c, row) in cone.chunks_exact_mut(2 * BINS).enumerate() {
            let centre = c as f32 * 5.0 - 90.0;
            let mut sum = 0.0;
            for d in 0..dirs {
                let z = (lateral[d] - centre) / 4.0;
                let w = area[d] * (-0.5 * z * z).exp();
                if w > 1e-6 * area[d] {
                    sum += w;
                    let src = &level[at(d, 0, 0)..at(d + 1, 0, 0)];
                    row.iter_mut().zip(src).for_each(|(r, s)| *r += w * s);
                }
            }
            row.iter_mut().for_each(|r| *r /= sum);
        }
        for d in 0..dirs {
            let x = ((lateral[d] + 90.0) / 5.0).clamp(0.0, (CONES - 1) as f32 - 1e-3);
            let (c, t) = (x as usize, x.fract());
            for i in 0..2 * BINS {
                let mean = cone[c * 2 * BINS + i] * (1.0 - t) + cone[(c + 1) * 2 * BINS + i] * t;
                let l = &mut level[d * 2 * BINS + i];
                *l = mean + opt.contrast * (*l - mean);
            }
        }

        // Keep the set neutral: no net colouration averaged over all directions above ~200 Hz.
        for e in 0..2 {
            for k in 0..BINS {
                let p: f32 = (0..dirs).map(|d| area[d] * 10f32.powf(level[at(d, e, k)] / 10.0)).sum();
                let keep = 1.0 / (1.0 + (200.0 / hz(k).max(1.0)).powi(4));
                let g = 10.0 * (p / total).log10() * keep;
                (0..dirs).for_each(|d| level[at(d, e, k)] -= g);
            }
        }

        // Apply the level change as a filter. Its phase is minimum phase at high frequencies but shared
        // by both ears at low ones, so it cannot alter the interaural time difference.
        let mut phase = MinPhase::new(&mut planner);
        let share: Vec<f32> = (0..BINS).map(|k| log_ramp(hz(k), 1500.0, 4000.0)).collect();
        let mut fitter = Fitter::new(&mut planner);
        let bins = fft_len / 2 + 1;
        assert!(bins <= MAX_BINS, "unsupported FFT length {fft_len}");
        let mut spectra = vec![Complex32::default(); dirs * 2 * bins];
        let mut spec = vec![Complex32::default(); BINS];
        // Fade out before the Nyquist frequency.
        let (top, slope) = (23_500f32.min(0.499 * fs), 3500f32.min(0.075 * fs));
        // Limit a filter to its share of the FFT and read its spectrum on the host's frequency grid. Reading
        // it at f * scale is the same as physically scaling the ear.
        let window: Vec<f32> = (0..TAPS)
            .map(|t| (((TAPS - 1 - t) as f32 / 23.0).min((t + 1) as f32 / 8.0).min(1.0) * PI / 2.0).sin().powi(2))
            .collect();
        let mut finish = |spec: &mut [Complex32], scale: f32, out: &mut [Complex32]| {
            let step = fs / fft_len as f32 * scale;
            fitter.run(spec, &window, step, out);
            for (k, o) in out.iter_mut().enumerate() {
                *o = *o * (1.0 - smoothstep((k as f32 * step - top) / slope + 1.0));
            }
        };
        let shift = -2.0 * PI * (HEADROOM - a.pre) as f32 / N as f32;
        let mut change = [vec![0.0f32; BINS], vec![0.0f32; BINS]];
        let mut angle = [vec![0.0f32; BINS], vec![0.0f32; BINS]];
        for d in 0..dirs {
            for e in 0..2 {
                for k in 0..BINS {
                    change[e][k] = (level[at(d, e, k)] - measured[at(d, e, k)]) / 20.0 * std::f32::consts::LN_10;
                }
                phase.compute(&change[e], &mut angle[e]);
            }
            for e in 0..2 {
                for k in 0..BINS {
                    let common = 0.5 * (angle[0][k] + angle[1][k]);
                    let p = common + share[k] * (angle[e][k] - common) + shift * k as f32;
                    spec[k] = h[at(d, e, k)] * Complex32::from_polar(change[e][k].exp(), p);
                }
                finish(&mut spec, opt.ear_size, &mut spectra[(d * 2 + e) * bins..][..bins]);
            }
        }

        // Mix mode: the level difference between the ears that all directions with the same lateral angle
        // share, with the power of both ears together made flat.
        let mut mix = vec![Complex32::default(); CONES * 2 * bins];
        let mut lead = vec![0.0f32; CONES];
        let difference = |c: usize, k: usize| cone[(c * 2) * BINS + k] - cone[(c * 2 + 1) * BINS + k];
        for c in 0..CONES {
            let side = (c as f32 * 5.0 - 90.0).to_radians().sin();
            for k in 0..BINS {
                let reach = (k / 8).max(2);
                let near = k.saturating_sub(reach)..=(k + reach).min(BINS - 1);
                let n = near.clone().count() as f32;
                // Left and right mirrored exactly, so that the middle is the same in both ears.
                let ild = near.map(|k| 0.5 * (difference(c, k) - difference(CONES - 1 - c, k))).sum::<f32>() / n;
                let least = MIX_LEVEL * side.abs() * log_ramp(hz(k), MIX_RAMP.0, MIX_RAMP.1);
                let ild = side.signum() * ((ild * side.signum()).max(0.0).powi(4) + least.powi(4)).powf(0.25);
                let ratio = 10f32.powf(ild / 10.0);
                change[0][k] = 0.5 * (MIX_POWER * ratio / (1.0 + ratio)).ln();
                change[1][k] = 0.5 * (MIX_POWER / (1.0 + ratio)).ln();
            }
            let (mut num, mut den) = (0.0, 0.0);
            for e in 0..2 {
                phase.compute(&change[e], &mut angle[e]);
                for k in 0..BINS {
                    let p = angle[e][k] - 2.0 * PI * HEADROOM as f32 / N as f32 * k as f32;
                    spec[k] = Complex32::from_polar(change[e][k].exp(), p);
                }
                finish(&mut spec, 1.0, &mut mix[(c * 2 + e) * bins..][..bins]);
            }
            for k in 2..6 {
                let w = 2.0 * PI * hz(k);
                num += w * (angle[0][k] - angle[1][k]);
                den += w * w;
            }
            lead[c] = num / den;
        }
        let ahead = (-a.el0 / a.d_el).round() as usize * a.n_az;
        let mix = Mix { spectra: mix, lead, delay: 0.5 * (a.delay[ahead * 2] + a.delay[ahead * 2 + 1]) };
        Self { fs, bins, n_az: a.n_az, n_el: a.n_el, el0: a.el0, d_el: a.d_el, spectra, delay: a.delay, mix }
    }

    /// Like [`HrtfSet::filter`] for mix mode: a source keeps its tone wherever it is, and left and right can
    /// be added up. Only the left/right part of `dir` matters. Allocation-free.
    pub fn filter_mix(&self, dir: [f32; 3], itd_scale: f32, shape: [&[Complex32]; 2], out: &mut [Vec<Complex32>; 2]) {
        let side = dir[1].clamp(-1.0, 1.0);
        let x = ((side.asin().to_degrees() + 90.0) / 5.0).clamp(0.0, (CONES - 1) as f32 - 1e-3);
        let (c, t) = (x as usize, x.fract());
        // The level filters already delay the far ear a little; two all-pass filters make up the rest. They
        // give the full delay in the bass and let it shrink as frequency rises.
        let itd = LOW_ITD * side * itd_scale - (self.mix.lead[c] * (1.0 - t) + self.mix.lead[c + 1] * t);
        let far = PI * itd.abs() / (1.0 - 1.0 / MIX_CORNERS);
        let step = self.fs / ((self.bins - 1) * 2) as f32;
        let turn = Complex32::from_polar(1.0, -2.0 * PI * step * self.mix.delay);
        for e in 0..2 {
            let row = |c: usize| &self.mix.spectra[(c * 2 + e) * self.bins..][..self.bins];
            let (lo, hi) = (row(c), row(c + 1));
            // One over the corner frequency of this ear's all-pass filter; 0 for a source in the middle.
            let period = if (itd >= 0.0) == (e == 0) { far / MIX_CORNERS } else { far };
            let mut rot = Complex32::new(1.0, 0.0);
            for (k, o) in out[e][..self.bins].iter_mut().enumerate() {
                let x = k as f32 * step * period;
                let all_pass = Complex32::new(1.0 - x * x, -2.0 * x) / (1.0 + x * x);
                *o = (lo[k] * (1.0 - t) + hi[k] * t) * all_pass * rot * shape[e][k];
                rot *= turn;
            }
            out[e][0].im = 0.0;
            out[e][self.bins - 1].im = 0.0;
        }
    }

    pub fn bins(&self) -> usize {
        self.bins
    }

    /// Samples between the start of a filter and the earliest possible arrival at an ear.
    pub fn pre_delay(fs: f32) -> f32 {
        HEADROOM as f32 * fs / ASSET_FS
    }

    /// Filters for a source in direction `dir` (unit vector: x front, y left, z up).
    ///
    /// `itd_scale` stretches the interaural delay, `shape` is a second filter for each ear, multiplied in.
    /// Allocation-free.
    pub fn filter(&self, dir: [f32; 3], itd_scale: f32, shape: [&[Complex32]; 2], out: &mut [Vec<Complex32>; 2]) {
        let az = dir[1].atan2(dir[0]).to_degrees();
        let el = dir[2].clamp(-1.0, 1.0).asin().to_degrees();
        let x = (az.rem_euclid(360.0) / 360.0 * self.n_az as f32).min(self.n_az as f32 - 1e-3);
        let y = ((el - self.el0) / self.d_el).clamp(0.0, (self.n_el - 1) as f32 - 1e-3);
        let (a0, e0) = (x as usize, y as usize);
        let (tx, ty) = (x.fract(), y.fract());
        let a1 = (a0 + 1) % self.n_az;
        let idx = [e0 * self.n_az + a0, e0 * self.n_az + a1, (e0 + 1) * self.n_az + a0, (e0 + 1) * self.n_az + a1];
        let w = [(1.0 - tx) * (1.0 - ty), tx * (1.0 - ty), (1.0 - tx) * ty, tx * ty];

        let mut tau = [0.0f32; 2];
        for (i, w) in idx.iter().zip(w) {
            tau[0] += w * self.delay[i * 2];
            tau[1] += w * self.delay[i * 2 + 1];
        }
        // To change the delay between the ears, always move one of them back: there is no room in front.
        let more = (tau[0] - tau[1]) * (itd_scale - 1.0);
        let tau = [tau[0] + more.max(0.0), tau[1] - more.min(0.0)];

        for e in 0..2 {
            let s: [&[Complex32]; 4] = std::array::from_fn(|n| &self.spectra[(idx[n] * 2 + e) * self.bins..][..self.bins]);
            // Interpolating the aligned spectra loses a little level where phases differ. The loss is made
            // up for, but only its broad trend: correcting bin by bin would ring for longer than the filter.
            let blend = |k: usize| s[0][k] * w[0] + s[1][k] * w[1] + s[2][k] * w[2] + s[3][k] * w[3];
            let loss = &mut [1.0f32; MAX_BINS][..self.bins];
            for (k, r) in loss.iter_mut().enumerate() {
                let level: f32 = (0..4).map(|n| s[n][k].norm_sqr().sqrt() * w[n]).sum();
                *r = (level / (blend(k).norm_sqr().sqrt() + 1e-12)).min(MAX_MAKE_UP);
            }
            let step = -2.0 * PI * self.fs / ((self.bins - 1) * 2) as f32 * tau[e];
            let turn = Complex32::from_polar(1.0, step);
            let mut rot = Complex32::new(1.0, 0.0);
            for (k, o) in out[e][..self.bins].iter_mut().enumerate() {
                let (mut sum, mut weight) = (0.0, 0.0);
                for (j, g) in SMOOTH.iter().enumerate() {
                    for n in [k.checked_sub(j), (j > 0).then_some(k + j)].into_iter().flatten() {
                        if let Some(r) = loss.get(n) {
                            sum += g * r;
                            weight += g;
                        }
                    }
                }
                *o = blend(k) * rot * shape[e][k] * (sum / weight);
                rot *= turn;
            }
            out[e][0].im = 0.0;
            out[e][self.bins - 1].im = 0.0;
        }
    }
}

/// Limits a filter to its share of the FFT and reads its spectrum on the host's frequency grid.
pub(crate) struct Fitter {
    inv: std::sync::Arc<dyn realfft::ComplexToReal<f32>>,
    long: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    time: Vec<f32>,
    long_time: Vec<f32>,
    long_spec: Vec<Complex32>,
}

impl Fitter {
    pub fn new(p: &mut RealFftPlanner<f32>) -> Self {
        let (inv, long) = (p.plan_fft_inverse(N), p.plan_fft_forward(4096));
        Self { time: inv.make_output_vec(), long_time: long.make_input_vec(), long_spec: long.make_output_vec(), inv, long }
    }

    /// `spec` has `BINS` values up to 24 kHz and is overwritten. `window` weights the response sample by
    /// sample; what lies behind it is dropped. The bins of `out` are `step` Hz apart.
    pub fn run(&mut self, spec: &mut [Complex32], window: &[f32], step: f32, out: &mut [Complex32]) {
        spec[0].im = 0.0;
        spec[BINS - 1].im = 0.0;
        self.inv.process(spec, &mut self.time).unwrap();
        self.long_time.fill(0.0);
        for ((l, t), w) in self.long_time.iter_mut().zip(&self.time).zip(window) {
            *l = t / N as f32 * w;
        }
        self.long.process(&mut self.long_time, &mut self.long_spec).unwrap();
        for (k, o) in out.iter_mut().enumerate() {
            let x = (k as f32 * step / ASSET_FS * 4096.0).min(2048.0 - 1e-3);
            let i = x as usize;
            *o = self.long_spec[i] * (1.0 - x.fract()) + self.long_spec[i + 1] * x.fract();
        }
    }
}

/// Phase of the minimum-phase filter with a given log magnitude, via the real cepstrum.
pub(crate) struct MinPhase {
    fwd: std::sync::Arc<dyn realfft::RealToComplex<f32>>,
    inv: std::sync::Arc<dyn realfft::ComplexToReal<f32>>,
    spec: Vec<Complex32>,
    cep: Vec<f32>,
}

impl MinPhase {
    pub fn new(p: &mut RealFftPlanner<f32>) -> Self {
        let (fwd, inv) = (p.plan_fft_forward(NC), p.plan_fft_inverse(NC));
        Self { spec: fwd.make_output_vec(), cep: fwd.make_input_vec(), fwd, inv }
    }

    pub fn compute(&mut self, ln_mag: &[f32], phase: &mut [f32]) {
        const UP: usize = NC / N;
        for (k, s) in self.spec.iter_mut().enumerate() {
            let (i, t) = (k / UP, (k % UP) as f32 / UP as f32);
            *s = Complex32::new(ln_mag[i] * (1.0 - t) + ln_mag[(i + 1).min(BINS - 1)] * t, 0.0);
        }
        self.inv.process(&mut self.spec, &mut self.cep).unwrap();
        let s = 1.0 / NC as f32;
        self.cep[0] *= s;
        self.cep[1..NC / 2].iter_mut().for_each(|c| *c *= 2.0 * s);
        self.cep[NC / 2] *= s;
        self.cep[NC / 2 + 1..].fill(0.0);
        self.fwd.process(&mut self.cep, &mut self.spec).unwrap();
        for (k, p) in phase.iter_mut().enumerate() {
            *p = self.spec[k * UP].im;
        }
    }
}
