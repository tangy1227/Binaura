//! The output limiter: full scale is never reached, and below the ceiling nothing happens.

mod common;

use std::f32::consts::PI;

use common::*;
use spatializer_engine::Limiter;

const FS: f32 = 48_000.0;
const CEILING: f32 = 0.891;

/// Run both signals through a new limiter, drop its latency and return the lowest gain as well.
fn limit(fs: f32, on: bool, x: &[Vec<f32>; 2]) -> ([Vec<f32>; 2], f32) {
    let mut limiter = Limiter::new(fs);
    let skip = limiter.latency();
    let mut out = x.clone().map(|mut c| {
        c.resize(c.len() + skip, 0.0);
        c
    });
    let [l, r] = &mut out;
    let gain = limiter.process(on, l, r);
    (out.map(|c| c[skip..].to_vec()), gain)
}

/// Everything but the tone, relative to the tone, dB.
fn impurity(x: &[f32], f: f32) -> f32 {
    let n = x.len();
    let hann: Vec<f32> = x.iter().enumerate().map(|(i, v)| v * (PI * i as f32 / n as f32).sin().powi(4)).collect();
    let s = spectrum(&hann, n);
    let sum = |tone: bool| -> f32 {
        (1..s.len()).filter(|k| ((*k as f32 * FS / n as f32 - f).abs() < 12.0) == tone).map(|k| s[k].norm_sqr()).sum()
    };
    10.0 * (sum(false) / sum(true)).log10()
}

#[test]
fn full_scale_is_never_reached() {
    for fs in [44_100.0, 48_000.0, 96_000.0, 192_000.0] {
        let n = 32_768;
        // The harshest signals as they leave the engine, far too loud: bursts of noise and single clicks.
        let boost = 8.0 * fs / 44_100.0;
        let near = |x: Vec<f32>| render(&mut engine(fs, 1), &dry(60.0, 0.0, 0.2), &[&x], 0).map(|c| c.iter().map(|v| boost * v).collect::<Vec<f32>>());
        let [bursts, _] = near(noise(n).iter().enumerate().map(|(i, v)| if i % 9000 < 3000 { *v } else { v * 0.01 }).collect());
        let [clicks, _] = near((0..n).map(|i| if i % 5000 == 700 { 1.0 } else { 0.0 }).collect());
        // A tone whose peaks all lie between the samples.
        let between = (0..n).map(|i| 2.0 * (PI * 0.5 * (i % 4) as f32 + PI / 4.0).sin()).collect();
        let slow = tone(40.0, 5.0, n);
        for (name, x) in [("bursts", bursts), ("clicks", clicks), ("between the samples", between), ("bass", slow)] {
            let quiet: Vec<f32> = vec![0.0; n];
            let (out, gain) = limit(fs, true, &[x, quiet]);
            let highest = out[0].iter().fold(0.0f32, |p, v| p.max(v.abs()));
            assert!(gain < 0.6 && highest <= CEILING * 1.0001, "{fs} {name}: {highest}");
            assert!(true_peak(&out[0]) < 1.0, "{fs} {name}: {} between the samples", true_peak(&out[0]));
        }
    }
}

#[test]
fn below_the_ceiling_or_switched_off_it_only_delays() {
    let x = [noise(20_000).iter().map(|v| 0.4 * v).collect(), tone(100.0, 0.85, 20_000)];
    assert!(limit(FS, true, &x) == (x.clone(), 1.0));
    let loud = x.map(|c| c.iter().map(|v| 5.0 * v).collect());
    assert!(limit(FS, false, &loud) == (loud.clone(), 1.0));
}

#[test]
fn it_lets_go_again() {
    let n = 48_000 * 12;
    let mut x = tone(1000.0, 0.5, n);
    x[..4800].iter_mut().for_each(|v| *v *= 6.0);
    let (out, _) = limit(FS, true, &[x.clone(), x.clone()]);
    let gain = |from: usize| {
        let peak = |x: &[f32]| x[from..from + 480].iter().fold(0.0f32, |p, v| p.max(v.abs()));
        20.0 * (peak(&out[0]) / peak(&x)).log10()
    };
    // Mostly after half a second, entirely in the end.
    assert!(gain(2400) < -9.0 && gain(4800 + 24_000) > -6.0 && gain(n - 480) > -0.02, "{} {} {}", gain(2400), gain(28_800), gain(n - 480));
}

#[test]
fn both_ears_are_turned_down_alike() {
    // Otherwise a source at the side would jump towards the middle with every peak.
    let x = [noise(30_000).iter().map(|v| 3.0 * v).collect::<Vec<f32>>(), tone(700.0, 0.2, 30_000)];
    let (out, _) = limit(FS, true, &x);
    for i in (500..30_000).step_by(37) {
        if x[0][i].abs() > 0.05 && x[1][i].abs() > 0.02 {
            let (l, r) = (out[0][i] / x[0][i], out[1][i] / x[1][i]);
            assert!((l / r - 1.0).abs() < 1e-3, "{l} left, {r} right");
        }
    }
}

#[test]
fn it_does_not_distort() {
    // A steady tone comes out turned down, but pure. Bass is the hard part: a hasty gain follows every swing.
    for f in [50.0, 80.0, 1000.0, 5000.0] {
        let (out, gain) = limit(FS, true, &[tone(f, 2.0, 144_000), tone(f, 1.0, 144_000)]);
        assert!((gain - CEILING / 2.0).abs() < 0.01, "{gain}");
        let d = impurity(&out[0][72_000..137_536], f);
        assert!(d < -70.0, "{f} Hz: {d} dB");
    }
}

#[test]
fn switching_does_not_click() {
    for first in [false, true] {
        let mut limiter = Limiter::new(FS);
        let mut out = [tone(1000.0, 1.5, 96_000), tone(1000.0, 1.5, 96_000)];
        let [l, r] = &mut out;
        for (n, (l, r)) in l.chunks_mut(480).zip(r.chunks_mut(480)).enumerate() {
            limiter.process((n < 100) == first, l, r);
        }
        let around = &out[0][48_000 - 3072..48_000 + 5120];
        let hann: Vec<f32> = around.iter().enumerate().map(|(i, v)| v * (PI * i as f32 / 8192.0).sin().powi(4)).collect();
        let noise = level(&hann, FS, 2500.0, 14_000.0) - level(&hann, FS, 960.0, 1040.0);
        assert!(noise < -75.0, "from {first}: {noise} dB");
    }
}
