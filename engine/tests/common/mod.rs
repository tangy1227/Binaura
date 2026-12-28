//! Helpers shared by the integration tests.
#![allow(dead_code)]

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::{Arc, Mutex, OnceLock};

use realfft::num_complex::Complex32;
use realfft::RealFftPlanner;
use spatializer_engine::{Engine, HrtfOptions, HrtfSet, RoomConfig, RoomKind, Settings};

/// The KU100 as measured, without the consensus ear or enhancement.
pub const PLAIN: HrtfOptions = HrtfOptions { consensus: 0.0, contrast: 1.0, ear_size: 1.0 };

/// Building a set takes a tenth of a second, so tests share them.
pub fn hrtf(fs: f32, opt: HrtfOptions) -> Arc<HrtfSet> {
    static SETS: OnceLock<Mutex<HashMap<String, Arc<HrtfSet>>>> = OnceLock::new();
    let mut sets = SETS.get_or_init(Default::default).lock().unwrap();
    let build = || Arc::new(HrtfSet::build(fs, Engine::fft_len(fs), &opt));
    sets.entry(format!("{fs} {opt:?}")).or_insert_with(build).clone()
}

pub fn engine(fs: f32, channels: usize) -> Engine {
    Engine::with_hrtf(fs, channels, hrtf(fs, HrtfOptions::default()))
}

pub fn room(kind: RoomKind) -> RoomConfig {
    RoomConfig { kind, size: 1.0, decay: 1.0 }
}

pub fn dry(azimuth: f32, elevation: f32, distance: f32) -> Settings {
    Settings { azimuth, elevation, distance, room: room(RoomKind::Off), ..Default::default() }
}

/// Render `input` (one signal per channel), then drop the latency.
pub fn render(e: &mut Engine, s: &Settings, input: &[&[f32]], tail: usize) -> [Vec<f32>; 2] {
    let (n, skip) = (input[0].len() + tail, e.latency());
    let padded: Vec<Vec<f32>> = input.iter().map(|x| x.iter().copied().chain(std::iter::repeat(0.0)).take(n + skip).collect()).collect();
    let refs: Vec<&[f32]> = padded.iter().map(|x| &x[..]).collect();
    let mut out = [vec![0.0; n + skip], vec![0.0; n + skip]];
    let [l, r] = &mut out;
    e.process(s, &refs, l, r);
    out.map(|c| c[skip..].to_vec())
}

pub fn impulse(e: &mut Engine, s: &Settings, len: usize) -> [Vec<f32>; 2] {
    e.reset();
    render(e, s, &[&[1.0]], len - 1)
}

pub fn spectrum(x: &[f32], n: usize) -> Vec<Complex32> {
    let fft = RealFftPlanner::new().plan_fft_forward(n);
    let (mut t, mut f) = (fft.make_input_vec(), fft.make_output_vec());
    let len = x.len().min(n);
    t[..len].copy_from_slice(&x[..len]);
    fft.process(&mut t, &mut f).unwrap();
    f
}

/// Highest level, between the samples too (8 points per sample).
pub fn true_peak(x: &[f32]) -> f32 {
    let n = x.len().next_power_of_two();
    let inv = RealFftPlanner::new().plan_fft_inverse(8 * n);
    let (mut long, mut t) = (inv.make_input_vec(), inv.make_output_vec());
    // The transform joins the end to the start: fade both out.
    let faded: Vec<f32> = x.iter().enumerate().map(|(i, v)| v * (i.min(x.len() - 1 - i) as f32 / 256.0).min(1.0)).collect();
    long[..=n / 2].copy_from_slice(&spectrum(&faded, n));
    long[n / 2] *= 0.5;
    inv.process(&mut long, &mut t).unwrap();
    t.iter().fold(0.0f32, |p, v| p.max(v.abs())) / n as f32
}

/// Mean power between two frequencies, dB.
pub fn level(x: &[f32], fs: f32, lo: f32, hi: f32) -> f32 {
    let n = x.len().next_power_of_two().max(8192);
    let s = spectrum(x, n);
    let (a, b) = ((lo * n as f32 / fs) as usize, ((hi * n as f32 / fs) as usize).max((lo * n as f32 / fs) as usize + 1));
    10.0 * (s[a..b].iter().map(|c| c.norm_sqr()).sum::<f32>() / (b - a) as f32 + 1e-20).log10()
}

/// How much later the sound reaches the right ear (seconds), from the interaural phase at 200-1200 Hz.
pub fn itd(ir: &[Vec<f32>; 2], fs: f32) -> f32 {
    let n = 16384;
    let (l, r) = (spectrum(&ir[0], n), spectrum(&ir[1], n));
    let (mut num, mut den, mut last, mut turns) = (0.0, 0.0, 0.0f32, 0.0);
    for k in (100.0 * n as f32 / fs) as usize..(1200.0 * n as f32 / fs) as usize {
        let p = (l[k] * r[k].conj()).arg();
        turns += if p - last > PI { -TAU } else if p - last < -PI { TAU } else { 0.0 };
        last = p;
        let w = TAU * k as f32 * fs / n as f32;
        if k as f32 * fs / n as f32 > 200.0 {
            num += w * (p + turns);
            den += w * w;
        }
    }
    num / den
}

/// Energy of `a - b` relative to `b`, dB.
pub fn difference(a: &[Vec<f32>; 2], b: &[Vec<f32>; 2]) -> f32 {
    let e = |f: &dyn Fn(f32, f32) -> f32| -> f32 { (0..2).flat_map(|c| a[c].iter().zip(&b[c]).map(|(x, y)| f(*x, *y).powi(2)).collect::<Vec<_>>()).sum() };
    10.0 * (e(&|x, y| x - y) / e(&|_, y| y) + 1e-20).log10()
}

/// White noise, uniform in -1..1, always the same.
pub fn noise(n: usize) -> Vec<f32> {
    let mut s = 0x9e37_79b9u32;
    (0..n).map(|_| { s ^= s << 13; s ^= s >> 17; s ^= s << 5; s as f32 / u32::MAX as f32 * 2.0 - 1.0 }).collect()
}

/// A tone at 48 kHz.
pub fn tone(f: f32, level: f32, n: usize) -> Vec<f32> {
    // In double precision, or the phase would be too coarse for a pure tone.
    (0..n).map(|i| level * (std::f64::consts::TAU * f as f64 * i as f64 / 48_000.0).sin() as f32).collect()
}
